<p align="right"><a href="../../fr/dev/functional-tests.md">Français</a> · <strong>English</strong></p>

# Functional guarantees catalogue

This catalogue also retains historical scenarios. Unlinked test names identify guarantees to check. Only results from the current suites establish Rust coverage.

`make tests-process-journeys ARGS='--project=chromium'` checks the editor and Chat against a disposable database, simulated providers and isolated calculations. The [testing protocol](process-qualification.md) explains how to replay one journey.

`make tests-process-python` covers HTTP authoring and launch, TLS retries, typed CPython output and a Monty decision. Neither invalid output nor confirmed cancellation may activate a successor. See the [Python profile](native-processes.md#python-capabilities).

`make tests ARGS=telegram` checks reception with a simulated Bot API and
disposable PostgreSQL. It covers token rotation, album replay, reopening a photo,
a voice message without a caption and the following text. A failed offset write
must roll back the message's files too. A caption must never trigger a text
reply, even after contact approval.

Run `make tests ARGS=postgres_chat_http_plain_codex_greeting` to send a
greeting and a directory lookup in the same private conversation. The
simulated provider checks that optional arguments and open dictionaries
are preserved. It receives the result of `team_list` before the second
reply. Chat delivers both replies without creating a Work.

Run `make tests ARGS=postgres_chat_http_plain_work_run_codex` to check the
tools offered to a synthetic ChatGPT provider in a private conversation.
The test covers a single Work created through `work_run`, the receipt sent
back to the model and delivery of the reply. An HTTP 429 before the tool call
must preserve the authorized tools on the fallback profile. After creation,
the fallback must receive the receipt without repeating the action, including
when the provider signals `usage_limit_reached` in a stream.
If the execution model is missing, Chat receives the rejection and no Work is created.

During the next model call and again after delivery, the test reads Chat
activity, round steps and LLM calls over HTTP. It checks the name, arguments
and result of the same `work_run` operation. Revoking the tool must hide
its arguments and output on the next read. Public events retain the name
and outcome.

End-to-end scenarios use the same profile for Chat and execution. They check
the SystemOne decision, the Work's `team_list` call and the final notification.
A 429 after the tool call passes its result to the same tier on the fallback
profile. The `postgres_chat_http_plain_work_run_codex_high_quota_without_stock_questions`
scenario verifies that the closed-choice classifier cannot request clarification even
in Chat. It checks the `EXEC:high` decision in Work history and the `team_list` page
after the profile switch.

The `postgres_work_scheduled_goal_admission` and
`postgres_work_goal_decision_dispatch` scenarios check that neither the
decision provider nor the text model can ask for clarification when a
scheduled Work has no recipient. The
`postgres_chat_http_plain_work_run_codex_recovers_from_truncated_decision`
scenario simulates truncated input. The profile allows text fallback and
the requester has an active connection separate from the catalog entry.
The journal must link both calls to one attempt and the Work must finish.
If the requester disables that connection while the decision is in progress,
the fallback must never reach the provider.

The test compares the inference value with the amount charged. The
simulated provider checks that the request carries no billing flag.
Run `make tests ARGS=postgres_chat_http_plain_work_run_quota_then_codex`
to check that tools remain available after an HTTP 402 when the connection
order is reversed.
Run `make tests ARGS=postgres_chat_http_plain_codex_explicit` to exercise
structured preparation for `@exec` with and without a quota rejection.

The `postgres_chat_http_plain_work_uses_the_durable_dispatcher` filter checks
that a text model can ask a distinct follow-up while avoiding answered questions
and duplicates within a single message. It checks the question delivered in Chat
and the history of all three routing decisions.
It replies to the first reminder, then sends a saved draft without an explicit target
after the second reminder. It checks that the same Work resumes, retries have no duplicate
effect, stale references are rejected, and an ambiguous draft is preserved when two
Works await answers in the same room.

Run `make tests-front-components ARGS='chat-recovery.spec.mjs execution.spec.mjs llm-calls.spec.mjs work-panel.spec.mjs --project chromium'`
to check Chat headers, steps, tool arguments and results in LLM calls, dispatch
calls in a paused Work and reopening each view. These tests use real components
with synthetic HTTP responses. They also cover read permissions, revoked access
and keyboard navigation. A late HTTP response must never restore a call archived
during the request.

Run `make tests-e2e ARGS='chat.spec.mjs --project=chromium -g "conversation admission runs|ordinary replies resume|Work tool details remain"'`
to check the assembled application. The browser sends a request and finds the same
Work ID in the tool receipt and the durable journal. It opens the steps and the LLM
call before and after reload, then reads the routing decision in the Work. Another
journey answers two questions with Enter, restoring the second draft after reload.
Both answers must reach the executor in a single execution of the same Work. The last
journey checks that a rejected call remains visible during and after execution
without exposing the rejected arguments. The server and PostgreSQL are isolated
and the provider is simulated.

Run `make tests ARGS=postgres_running_calls_http` to check that running calls
expose the charge and inference value. The billing flag stays inside accounting.
The test also covers legacy denial reasons. Run
`make tests ARGS=postgres_work_management_reads_legacy_attempts` to verify that
the Work activity for incoming mail reports the fallback without disclosing
the billing mode.

Run `make tests ARGS=cold_start_builds_the_first_worker_http_client` to
verify in a fresh process that the first worker can build its HTTP client
before any other connector starts.

Run `make tests ARGS=postgres_work_http_live_pause_resume` to exercise the
PostgreSQL listener and pause and resume a Work during a provider call.
For a second Work the test interrupts the worker before it applies the result.
Once the receipt is durable and the lease expires, the restarted worker
completes the Work. Two duplicate notifications leave the result, attempt
count and physical call count unchanged.
`make tests ARGS=postgres_chat_http_work_resume_survives` also covers
restarting a queued Work from Chat and revoked permissions.

Run `make tests ARGS=postgres_chat_http_plain_work_run` to follow a Chat
request through its completion notice. Rig handles Chat and routing. The
Claude CLI executes the Work. The scenarios cover amendments while waiting,
replacement and a single contribution. Revoking access before the peer
replies or during synthesis must block delivery. The
`postgres_chat_http_plain_work_peer_message` filter checks both messaging
accounts as well. Replaying a notice must return the original message,
including for an earlier routing decision. A receipt for another lease
is rejected. The `postgres_work_http_internal_delegation` filter checks
delegation via the Work API with and without a dispatcher.

Run `make tests ARGS=postgres_chat_http_work_resume` to follow a Work from
a Rig Chat round to its Claude Agent result. The test repeats the request
after a failure and after a pause, restarts the worker and checks that only
one new attempt runs. A pending clarification must remain on hold with a
visible explanation. Chat must explain the refusal to resume an incompatible
historical checkpoint and preserve the original attempt. After a harness
change the API must reject the retry without changing the Work revision.
Restoring the original harness allows a retry of the effect-free failure.
An API retry keeps the selected role. Revoking it before the worker restarts
must prevent further calls even if another role still allows retries.

`make tests ARGS=postgres_chat_http_work_queues` checks control of queued Work
from Chat. The acknowledgement must identify that Work and match the posted
message. Changing the acknowledgement must return a conflict and leave the
revision intact.

`make tests ARGS=postgres_chat_text_directory` compares the tool usage count
with the call journal, including revocation before delivery. After a later
message, the header and steps of a failed turn must retain executed tools.
A proposal for a disabled tool remains absent. The
`postgres_agent_official_claude_deep_resumes` scenarios follow a directory
proposal through a human decision. Its public ID stays stable and a late
reply cannot count it twice. The tool list omits arguments and private results.

`make tests ARGS=postgres_work_http_plan_` follows the steps of a plan through
the final report. Restarting the Work worker must preserve a recorded milestone
exactly once. If the provider rejects the next request with HTTP 422, the step
must fail while retaining the milestone, tool name and incurred cost. The
journal must show exactly one rejected call for that turn.

`make tests ARGS=postgres_process_work_admission` and
`make tests ARGS=postgres_goal_referrer` follow a question from the Claude
turn through the Rig continuation. They check the run identity, model,
request limit and total cost after the reply.

Run `make tests ARGS=postgres_work_http_explicit_exec` to check two paths.
For new Work, Claude Agent must use the model for the requested effort or
the standard fallback. Repeating the launch must leave a single billed call.
Creation must reject an incompatible provider. For historical Rig attempts,
the tests start from synthetic queue entries. Resuming after a pause or an
expired lease must preserve the routing decision and avoid creating a second
contact. Archiving the project task during a pause must block a resume without
changing the revision. If another role takes over the task edit privilege before
execution, the work item must return to a paused state. The same work item can
resume once the privilege is restored. Reading an approval request while the
scheduler rechecks it and then answering it must succeed without a deadlock.

Run `make tests ARGS=postgres_work_http_run_uses_the_native_worker` to check
that a tool receipt arriving after lease expiry prevents a second execution.

Run `make tests ARGS=postgres_work_http_project_retry` to retry a failed Rig
Work linked to a project task over HTTP. An archived task must return HTTP 403
without changing the revision. Archiving the task, changing the project share
to read-only or revoking retry permission after acceptance must leave the
attempts and call count unchanged, even for an older ticket without a selected
role. A project owner who retries work assigned to another user’s agent must
retain permission to manage that agent. Retrying after access is restored must
add exactly one call.

The `postgres_document_text_editor_resolves` and `postgres_project_tasks`
filters cover attachments. The first requires a disposable cache. Revoking a
share must block the selected user or agent from reading a cached preview
while the owner retains access. When several tasks reference a file, each revoked
path must stop serving its data. Source lookup must keep finding an authorized
task until the last reference is removed.

Run `make tests ARGS=postgres_work_http_file_copy_requires` to check transfers
with the pinned Claude client. The private Chat must receive the current work
item’s file contents. The client must be unable to send another work item’s
file. The same test covers image reading and voice message delivery.

Run `make tests ARGS=postgres_work_http_browser_session_is_private` to exercise
a historical work item with Chromium on an isolated site. The test requires
all six approvals and tracks progress between requests. The form must stay
open while the second decision is pending. The test checks that the
agent owns the screenshot, another agent cannot reuse the session, and the
browser releases the session when the work ends.

Run `make tests ARGS=postgres_chat_http_explicit_work` to check explicit Chat
commands, objective correction, requested effort and single result delivery.
Rig prepares the objective and Claude Agent runs the Work. The test switches
to OpenAI Messages and checks that replacing the assignment during preparation
prevents execution.

Run `make tests ARGS=postgres_work_official_claude_corrects_document` to
submit a folder URI, then `document://` with the same draft. With or without
approval, expect one explicit rejection, one document and one revision.
The test also interrupts receipt delivery at the gateway after the write.
The API must reject a retry with HTTP 409 and preserve the document revision.
The `make tests ARGS=postgres_agent_work_claude_reads_the_settled_turn`
scenario queues a lease check behind a tool and checks that the terminal
result can be read again without another model call.

`make tests-rust-checkout` also exercises Console through the Work API with
Claude Agent, a simulated provider, PostgreSQL, OpenSSH and a signed v3 helper. Declining
must leave the disk untouched. Approval produces exactly one write. The
scenario checks stdout, stderr, exit status, the output cursor, stdin,
session isolation and repeated stops. If both leases expire after a write
and before its receipt, retry must return HTTP 409 and preserve a single write.
`make tests-rust-console` covers the
standard SSH shell, including a large stderr stream. `make tests-rust-console-admin`
checks launch deduplication and timeout on the built-in v2 account.

`make tests ARGS=--events` exercises the Files and Projects pilot on two
disposable Rust servers and PostgreSQL. It checks access to bytes, scoped
notifications, revocation rollback on admission failure, and Dream suspension
and recovery. Measurements under `artifacts/events/` compare sharing commands
for 1 and 100 recipients with an initially empty queue, a backlog and a queue
that Dream is draining. After the second server stops, the first must resume
monitoring without a restart. Chromium reopens Dream, checks for server errors
and retries a single failed action.

`make tests ARGS=--events-admin` isolates installation over existing history,
publication and targeted retry in Chromium, then a PostgreSQL restore to another
database. Pruning keeps deduplication keys and the siblings of failed deliveries.
The test checks batches of 500, 1 and 0, retained deliveries across an upgrade,
the expiration counter after restore and retry, and priority and branch statistics
with known delays, including one outside the window. On mobile, it opens a single
branch, both actions of one occurrence and the source receipt's deliveries.
Component scenarios in
`dream-events.spec.mjs` cover publication conflicts, revoked access, read-only
mobile access, on-demand loading, a late response after opening another receipt
and retrying a failure beyond the first page. Denied access to a receipt clears
loaded rules and history. A fresh authorized read restores access.
The Dream receipt HTTP test revokes
configuration access while keeping edit privileges. Publication, suspension,
resumption and retry must then return 403 and preserve the previous state.

`make tests ARGS=--events-consumers` checks the existing domain workflows alongside
the new signals. Two teams grant access to the same file. A user and an agent lose
read access only after leaving the second team. For a Process wait, the timer
wins against a signal emitted at the deadline. Two earlier signals produce a
single wake receipt. The suite also covers uncertain
Mail delivery, Chat drafts and replies, Process
callbacks, Goal decisions, document and skill permissions, sessions and plugins.
A passing result does not establish emission of a conditional event.

`make tests ARGS=--events-commands` sends HTTP commands to the installed server.
The first journey changes the Web Push delay and contact with Dream paused.
It checks resumption, a second pause and restoration of the default setting.
Equivalent writes produce no transition event. For the other journeys, the
client keeps Dream paused, publishes a rule revision per journey and compares
pending delivery types and counts. Denials, conflicts and replays must produce
no additional delivery. Saving a topic, memory item, Lab dataset or external
process definition without changes preserves its revision or stored record.
The suite distinguishes metadata, BPMN, ownership and archive changes to
native definitions. It covers concurrent writes to a connection parameter,
preserving a secret and changing enforcement of a global parameter. Reading
a manual maintenance receipt still requires permission. Rejected delivery
admission rolls back a topic assignment, a document upload or a room mute.
Batch classification checks removal from the original topic and addition
to the new topic after a version conflict. Invitations use a
synthetic SMTP server on the internal test network. After the first journey,
delivery checks stop at admission.

`make tests ARGS=--events-producers` runs selected Rust scenarios individually
on disposable PostgreSQL. The test binary counts event names after commit and
checks their multiplicity without logging business content. This works even
without active rules. Calendar checks distinguish Work and Process admissions,
repeated failures, cancellation and relaunch. Connection checks also cover
changes to management scope, delegation and permission inheritance.
The library covers Data and Process links, duplicate internal references and
document application consent. The Chat scenario exercises two room members
and a linked external identity.
Separate checks cover delivery and the effect observed by the recipient.

The `postgres_file_index_` scenarios cover URI revalidation, truncated listings,
duplicates, moves and HTTP cancellation. They check both catalogue state and
Dream deliveries after a lost reservation, a projection failure or a change
to connection parameters.

The `domains` HTTP scenario compares the live catalogue with both project
inventories by event name, source and level. It covers rollback on delivery
failure, replay, parent progress, connections, roles, skill categories and
folders. Project settings cover permission denial and an unchanged save.
Goals cover changes to the referrer and cadence, resumption, a repeated
run request, pausing and completion. Requests stay pending during the replay
check. The calendar journey distinguishes a move at constant duration
from an extension. A duplicate UID and a stale revision emit no event.
The `postgres_goal_recurrence_projects_and_recovers_exact_durable_passage` test
checks actual cycle deliveries under concurrent admissions and Process decisions.
The agent editor repeats two team changes. The Skills journey replays a policy
update and reuses a package key after an injected admission failure.
The Rust test `event_launch_domain_signals_are_source_bound_and_payload_free`
exercises routing for every business signal. Producer verification also
requires the corresponding command journey.

The indexing scenario reconciles Dream claims, successes and failures with
delivered refreshes. A refresh cannot create another monitored run. The
`cache` scenario opens the catalogue ten times with an active rule and counts
rule fetches in PostgreSQL. It allows for independent server renewals.
The sharing transaction measurement also checks for zero registry reads.

`make tests ARGS=--events-files` checks recovery of a projection after lease
expiry. Failure of the next attempt schedules one retry. Once the budget is
exhausted, the receipt remains in error with no lease. The test also checks
claim, start and result ordering, their shared receipt and access denial for
another user. It isolates the HTTP, Samba and WebDAV journeys included in
`--events`. A disposable Samba server hosts a synthetic file. The client
creates the connection over HTTP, lists the directory and renames the file.
It then tries to rename the directory to an occupied destination (409) and
retries with a free name. The test checks the bytes on Samba, catalogue
identity, one immediate wake and one Dream delivery per expected event.

The same scenario requests a recursive traversal and checks Memory links,
depth and entry limits, then pagination across 501 files. A SQL constraint
rejects the final write of a page to verify full rollback. The test pauses
Samba during a read and cancels the traversal or changes the connection
before the server receives the response. The PostgreSQL scheduler test
also covers recovery after lease expiry and exhaustion of the retry budget.

The Nextcloud client queries a synthetic WebDAV HTTP server. Two recursive scans
check filename encoding, account isolation and retention of a file omitted from the
second listing, without another first observation or a deletion.

In the same suite two synthetic Mail accounts receive the same reference.
The HTTP journey checks the scope of the `high` rule, denial without permission
or on a blocked receipt, rollback of Work creation when the queue rejects a
delivery and uniqueness across concurrent requests. It revokes `mail_process`
after a claim and checks the `access_lost` reason. Work stays paused and no
request reaches a provider.

The scenario suspends and resumes one rule across two servers. It checks
permission denials, revision conflicts and preservation of pending deliveries.
It freezes one instance, later rejects its lease renewal and checks that a
rejected edit after expiry leaves project rights and version unchanged. A
filter change during admission blocks the old direct call at confirmation.

Lock contention must not announce the same idle slot twice. A request waits
without an attempt while both work and a call are active. Once both end,
the test forces another action to fail. Only that action may retry, at or
after its due time and within two seconds of it.

The PDF journey shares two PDFs and a text file whose name ends in `.pdf`.
It checks simulation, two reader tabs and the absence of notices to a third
party. A forced receipt failure rolls back the summaries while keeping the
classification. Revoking one share prevents that PDF's summary retry and
its suspended thumbnail from publishing. For the other PDF, the test checks
page references and WebP bytes through the file browser, then reads the
same receipts from a second server.

The 100-recipient run checks that the backlog shrinks while new requests
arrive. The monitoring scenario compares actual WebSocket signals with
per-recipient receipts. It separates projects and revisions and checks suspended
rules. Rejecting a secondary receipt still lets the leased action complete.
Failure of the leased action rolls back both the notification and the related
receipts. The configured delay is measured between operations that emit signals.
With 6,000 requests from one project queued during a pause, the test checks
all three priority levels and times the oldest request, queued at `low`.

In Chromium, `back/tests/events-browser.mjs` opens a shared file in two Files
tabs and from a Project task. Revocation closes all three previews and keeps
another file open without downloading it again. The test times local delivery,
reconnection and periodic catch-up after revocation on the other server
separately. It then switches accounts and reloads the page. The component
tests in `file-browser.spec.mjs` and `project-attachments.spec.mjs` delay replies
to verify that a stale authorization cannot reopen cached content and that an
authorized read can finish during a refresh.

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
`work-panel.spec.mjs` preserves Work details across a message-boundary change and closes
them when the conversation changes. `llm-calls.spec.mjs` exercises shared resource details;
`agents.spec.mjs` covers retry and clearing revealed MCP tokens when changing agents.
The frontend baseline enforces acyclic module dependencies and no private cross-module
imports. These guarantees do not replace assembled-application E2E tests.

The service catalog and self-contained YAML are covered by
`app/services/tests/test_service_catalog.py`: SVG/PNG/GIF icons, legacy YAML, secret-free
presets, compatibility and atomic refresh with offline fallback.
`back/tests/dbadmin/service-naming.sh` checks identities, connections, secrets
and permissions. It requires rejection when distinct services occupy the old
and current names. With a single identity, it checks the transition from
`tool_admin` to `service`, policies and receipts on replay.
Messenger configuration tests check that a driver change does not
reconcile the Services catalogue.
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

`back/app/plugin/provider_tests.rs` covers the HTTP registry with disposable PostgreSQL,
access denials, replacement, removal, JSON templates and revocation. The drawing journey
checks PNG persistence, conflicts and source recovery after revocation. `plugins.spec.mjs`
and `document-formats.spec.mjs` exercise administration and draft preservation in Chromium
with a simulated API.

`make tests-e2e ARGS="plugin-release-lifecycle.spec.mjs --project chromium"` installs a signed ZIP
on an isolated instance and checks reopening after an update rejection and reinstallation.

`app/chat/tests/test_attachment_http.py` verifies that history restores the
initial table without a network call and that filtering stays bound to its room.
`chat-document-workspace.spec.mjs` checks that the filtered table is saved as editable
HTML, restored on reopening and included in the PDF export request.

`app/calendar/tests/test_contacts.py` protects optional event references to the agent's private
Contacts: MCP creation/updates, explicit removal, preservation across edits and remote refreshes,
history, merge/forget lifecycle, recurrence splitting and due-Work context without expanded
rights. The creation journey in `front/browser-tests/calendar.spec.mjs` also preserves the
selected contact after a save failure.

`app/calendar/tests/test_context.py` protects bounded automatic agenda context and access to
personal agenda functions from work items and conversations, with live function permissions.
The conversation projection exposes only `calendar_list` and `calendar_events`. The tests
also check revocation on an already mounted MCP server and calendar writes in work items.

`app/calendar/tests/test_providers.py` exercises Google Calendar and Microsoft Graph on
a synthetic HTTP boundary: discovery/read-only access, DB round trips, creation retries
after lost replies, ETags, incomplete-response preservation, all-day dates and recurrence
exceptions across daylight-saving changes. `test_mcp_oauth.py` also covers calendar consent
for Google/Microsoft/CalDAV, refresh-token rotation and independent MCP grants.
`mcp-oauth.spec.mjs` exercises both authorizations together, error recovery and targeted
disconnects with real components.

`app/goal/tests/test_calendar.py` covers passage identity, exact Work association, future-only
planning edits, interruption recovery, lateness, pause/resume and timezone boundaries.
`goals.spec.mjs` checks fixed recurrence save/reopen. `calendar.spec.mjs` checks projected
then cycle-linked passages, Goal/Work links and absence of competing Agenda actions on mobile
and desktop, in light and dark themes. HTTP checks separately enforce privileges and Agent scope.

`front/browser-tests/calendar.spec.mjs` exercises the full Agenda workspace: creation and
reopening, timezones, all-day dates, recurrence, moves, drafts retained on conflicts or failures,
Work actions and access, settings, CalDAV conflicts and late responses.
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
the absence of calendar reads. The former connection diagnostic listing calendars and work items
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
of browsing and actions, lost admissions, Work outcomes and idempotent relaunches.
`test_ical.py` covers cancellations, exclusive dates and daylight-saving timezone behavior.
`test_volume.py` loads 10,000 and 100,000 synthetic events, verifies complete windows above
1,000 occurrences and rejects source parsing during warm reads.
`test_source_domain_boundaries.py` protects HTTP reads/mutations/conflicts by privilege and scope.
Former expectations of live provider reads, full native-feed rewrites and retired-setting
compatibility are removed: the contract is local, with no historical data to migrate.
Qualification against an actual Nextcloud server remains separate.

`app/services/tests/test_capabilities.py` verifies one protocol per capability, consistency
with configurations, custom identifiers retained across edits and exports/imports, and
idempotent selection backfill. `system-services.spec.mjs` also covers the selector and **+**
button, duplicate prevention, catalogue failure recovery and reopening a plugin catalogue entry.

`app/agent/tests/test_operating_instructions.py` checks editing, disabling and resetting the
common Work/text/voice guide, preservation of executor-specific additions and frozen Lab
prompts. `app/lab/tests/test_operating_benchmark.py` checks real reference contracts, detection
of missing effects, equivalent clock notation and clustered repetitions/translations with
infrastructure failures excluded. `test_reference_corpus.py` covers authenticated import and
persistence. The [paired campaign](lab-reference-corpus.md)
uses real models with simulated tools; its scores do not prove business effects.
Conversation-boundary cases require a work item attempt when means are unknown and protect
prohibitions, human choices, Process priority and direct reads. Mutations remove a required
call or add a forbidden Work to verify the oracles. The benchmark can reuse complete prompts
from a prior freeze, rejecting different models, effort, inputs, tools, fixtures or oracles.
Composition tests cover unique policy injection and shared capability context for text,
turn-based voice and realtime voice. None of these judgments is added to the runtime.
`test_executor_outcomes.py` also reproduces raw argument equality rejecting defaults bound
by the framework. Earlier references supplied arguments explicitly; new cases exercise
omission and genuinely different values.

`app/goal/tests/test_autonomous_goal.py` exercises continuation without reviews or automatic
pauses, unchanged tracking, retained Work results, stale decisions, leases, human pauses and
obsolete pause recovery with PostgreSQL. `test_review_retirement.py` verifies idempotent
metadata cleanup and preservation of Work and its state. Contraction of the reference is
part of the historical upgrader tests.
Review cancellation tests are retired because Goals no longer control
those work items. The unused generative Goal schema and its specific tests are removed; editable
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
events and with Send and Receive work items. Backend tests also cover the race
between receipt and a timer, and emission once per work item instance.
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
Work, or an exclusive Event-Based Gateway. It checks replay of the first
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
termination on the first token, recovery while stopping a work item, and isolation
of the affected subprocess or instance. The Chromium journey saves the event
and verifies that a parallel timer is stopped.
`test_bpmn_error_end.py` verifies BPMN error references, exact-code priority,
propagation through nested subprocesses and calls, stopping before delivery to
the boundary, and the uncaught failure code. The Chromium journey saves an
Error End and verifies the boundary path executed by the process.
`test_bpmn_event_subprocess.py` verifies interrupting Error Start XML,
precedence over a boundary, recovery while stopping a work item, outward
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
flow. It also verifies confirmed shutdown of an attached work and all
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
and work activation with two distinct links despite a duplicate and a late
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
flow identifiers across files. work items can infer a Message from an imported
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
`test_bpmn_global_work_items.py` covers local and imported Global work items, port
contracts, non-operational elements, and script execution by the isolated
runner. It verifies the admitted revision after edits and restart, and
prevents integration of an incompatible output.
`test_bpmn_global_user_work_items.py` checks call-level performer precedence,
XPath assignment, inbox and delivery ports, rejection of unauthorized or
invalid replies, and response replay after recovery.
`test_bpmn_global_rule_work_items.py` checks the Service operation binding,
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
and run a capped work.
`test_foreach.py` verifies saving, BPMN import, restoration, and sequential
traversal, including duplicates, empty arrays, and a type mismatch. Chromium
checks insertion from connection handles and persistence of both branches and
bindings after reopening.
`test_bpmn_multi_instance.py` verifies BPMN round-trips, restart-safe parallel
admission, isolated convergence and cancellation. The Chromium scenarios verify
selecting, saving and reopening both modes and instance sources. The end-to-end
journey executes the parallel subprocess saved in the editor.
The same suites cover work collection associations, retained input and output
selections, and the overall activity state before the final instance. The
application journey executes a sequential work against an array and verifies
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
during cancellation, stopping work items and child processes, rejecting late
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
AI Work and simple IF scenarios verify the actual transmitted contract: selected values,
file/document URIs, absence distinct from null, output expectations and constraints,
prepared parameters and exclusion of unselected variables. Text and decision LLM variants
retain this context through the provider without creating an auxiliary agentic Work.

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

## Check the agent facade without a remote model

`make tests ARGS=--agent-browser` opens the production bundle in Chromium
on an isolated Docker network. It exercises the Rust server, PostgreSQL,
permissions and Socket.IO. Only the model provider is simulated.

1. In a task’s Conversation tab, request another task in the same project.
   Find the permission request in Chat and reload before granting access once.
2. Reopen the conversation. The test matches the permission request and
   reply by message ID. It verifies that exactly one task was created after
   approval and that the model received that task’s ID.
3. Submit an `@work` request. The dispatcher chooses direct execution.
   The displayed completion message must match the Socket.IO notification
   and the delivery recorded by Work.

The test links five physical calls to four admission receipts. The two
calls on either side of the approval belong to the same attempt. It checks
the Conversation and Work result references and recomputes the digests of
all eight input and result files. Reloading the browser exercises client
recovery. The worker loss scenario below covers recovery on the server.

The local provider speaks the harness protocol. Tests use the actual driver,
authorization checks and, for stateful journeys, disposable PostgreSQL.

| Command | Guarantee |
|---|---|
| `make tests ARGS=app::llm::rig::scripted` | An unexpected, extra or missing generation fails the scenario. |
| `make tests ARGS=app::agent::execution::` | A client can reconnect without a second charge. A stale command fails after two consecutive waits. The streaming test counts SQL statements for 10 and 10,000 fragments. |
| `make tests ARGS=postgres_chat_approval_survives_worker_loss_without_repeating_the_effect` | After interruption, Chat returns the result of the same tool call to the model and the project contains exactly one task. |
| `make tests ARGS=official_cli_` | The bundled Claude executable uses a local Messages server, including decision recovery and stream interruption. |

In Chat, open the Documents panel after delivery and check the tool references,
their order and current access. The test
`postgres_chat_text_directory_rechecks_the_tool_before_delivery` compares the
same round with and without its compact index. In the Lab, source searches
cover historical inline calls and file-backed journals. The scenario
`postgres_lab_call_candidates_filter_history_and_refresh_manager_scope`
checks the matching content and loss of access.

## Collect failures before a release

Automatic CI runs `make tests-rust-quick`. It checks token and cost reservations separately,
late start responses after terminal callbacks, and data recovery after an interruption.
The [testing guide](testing.md) explains how to measure these journeys with LLVM.
Complete functional suites require **Quality → Run workflow
→ full** on GitHub or `FULL_FUNCTIONAL=true` in a manually started GitLab pipeline.
Component suites and assembled journeys use `--max-failures=0` to retain all failures
from the same candidate. The three browsers remain isolated, with one pass per browser
and a failing exit status whenever a case fails. Stability repetitions remain explicit.
For batch diagnosis, freeze the
sources, finish collection, then group corrections and verify the affected journeys.
An interrupted collection does not establish functional validation; resume missing cases
without blindly replaying completed cases. Publication requires Security for the final
commit and `make release-check`; Quality results remain separate and do not gate source release.

## Mail consent and explicit admission

`e2e/specs/mail-inbound.spec.mjs` opens a synthetic header on mobile and desktop.
The `mail_get` request goes through MCP and Permissions. A header alone cannot
expose the body or create a Work. A separate scenario starts with an authorized,
previously read message, calls `POST /api/mail/inbound/{id}/admit` and finds the
same paused Work on a second call. The Rust server no longer creates a Work
automatically when the user approves in Permissions. The MCP client must resume
the read and admission requires an explicit request. Concurrent requests and
transaction rollback are covered by `back/app/dream/receipts/tests/mail.rs`.

`e2e/specs/mail-approval.spec.mjs` checks decisions through Chat, Permissions
and the journal API. MCP approval reserves delivery until the caller resumes.
For a pending standalone message, an unreachable SMTP server leaves delivery
uncertain. None of these browser scenarios delivers email.
`back/app/mcp/tests/administration/mail.rs`, run by
`postgres_mcp_authorized_reads_use_live_agent_service_and_token_scope`, uses
IMAP and SMTP doubles to check resumption after approval, attachments,
archiving and duplicate delivery prevention. `e2e/specs/webmail-drafts.spec.mjs`
checks persistence of a personal draft and its attachment while offline.

## Capacity-routed document RAG and file deletion

`app/file_share/tests/test_resource_index.py` covers reuse across agents, edited
summaries, JSON pointers, combined recall, Work and file access, revocation, cleanup,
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

Real-provider journeys require an isolated installation, dedicated accounts and explicit authorization. Tools tied to retired internal interfaces have been removed. Verify persisted effects through public APIs and record untested cases.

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

`bridge/huggingface/tests/test_resources.py` covers work catalogs, pagination, live-provider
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
composition of both upgrade generations, rollback and persistent revocations.
`test_source_domain_boundaries.py` covers the five HTTP audit reproductions, positive and
foreign-scope reads, Calendar and secret-free metadata. Permission choices also check
buttons, typed replies and interrupted delivery after revocation. Restoring authority
never replays an old answer.

In `e2e/specs/chat.spec.mjs`, a Work launched from Chat requests `image_generate`.
Each of the four choices is exercised by keyboard after reopening on mobile. The test
checks the original room, seven simulated minutes without an inactivity warning,
the tool receipt and the catalogue sent to the next model call. The synthetic provider
counts one generation after approval and none after denial. An independent revocation
during the wait must prevent dispatch.

The PostgreSQL scenarios `postgres_work_image_approval_returns_to_origin_and_remembers_the_exact_function`
and `postgres_work_http_mixed_media_batch_preserves_the_approved_image_and_recovers`
cover private fallback for archived or shared rooms, the scope of remembered choices
and recovery from an incompatible tool batch. The Work inspects the image metadata,
converts the image to PDF and delivers both links in its final answer. A variant
lists the private folder before conversion and corrects an invalid destination.
The model receives the result without repeating image generation. The MCP test
checks receipts after JSONB storage, private reads and loss of access to a listed
file. Messenger tests exercise two concurrent
requests and duplicate delivery. The `document-authorization.spec.mjs` and
`tool-authorizations.spec.mjs` journeys check reopening the original thread and the
effective rule in Permissions.

`postgres_pool_isolates_interrupted_requests` interrupts transaction startup on a
single PostgreSQL connection and separately triggers a SQL error. It checks that
the next request has a clean transaction in both cases, with and without
`DB_POOL_PRE_PING`. `postgres_chat_room_work_reads_external_history_under_live_membership`
exercises the Chat panels during a concurrent room update and after access revocation.

`e2e/specs/rbac-isolation.spec.mjs` opens assembled application functions using a distinct
role for each reader/operator, including Lab sections, settings, users and RBAC management.
Chat/Team composition exceptions and Dream's global scope are explicit. Unexpected API
denials from neighbouring domains are never ignored. A synthetic document reference makes
the Memory-only role exercise populated content without requesting Documents icons or previews.
Document readers do not load ownership editing options. Component scenarios cover role
changes, preserve authorized personal icons and clear thumbnails after revocation.
Preview scenarios use their source
rights rather than reusing Work access for every object. `useAgentChoices.test.mjs`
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
preserves the work items tab and direct Work links while privileges load;
`domain-access.spec.mjs` retains denials and the absence of unauthorized domain requests.

## Team qualification with real models

`tests/test_agent_team_recovery.py` covers bootstrap without reseeding, rejection of a different
run identity or configuration, backend-only fault injection, retained restart errors and waiting
for a durable instruction before interruption. Completed work proves neither fault injection nor
preserved contributions. The optional real `--restart-after-amendment` run retains before/after
states and still requires review.
`--restart-after-write` additionally requires the committed revision to survive and delivery after
restart; tests reject a lost revision, a changed hash or an earlier delivery.

`app/work/tests/test_amendment_service.py` covers an instruction received during two delegations,
idempotent replay, application order, recovery in a new session and the queue limit. Human pauses,
cancellation and incompatible checkpoints retain their protections. `app/work/tests/test_collab.py`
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
Recent activity without a second Work and result list.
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

The historical `test_turn_relevance_benchmark.py` scenario measures the items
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
Turn and LLM inspection use Services scope. work items and their `galaris://work/` projections
use the separate work items scope.
`service-parameters.spec.mjs` exercises the shared form, atomic saving, errors and reopening.
`test_conversation_admin_mcp.py` exercises text and voice inspections with Services scope,
Chat function permission and live revocation in one MCP session.
`management-scopes.spec.mjs` exercises the Agent, Services, Processes and Goals forms,
their MCP calls, Galaris inspection and a campaign backed by a native Dataset. Process campaign
tests also cover idempotency, conflicts and the absence of a Document created to
store synthetic inputs.
`app/goal/tests/test_goal_runner.py` checks inline Goal descriptions, the sole tracking Document
and stale judgements. `test_content_upgrade.py` checks current description transfer, replay and
rollback without changing tracking. `e2e/specs/goal-content.spec.mjs`
checks saving the description through the UI, reopening tracking and preserving personal filing
after a Goal rename. `app/document/tests/test_goal_folders.py` replaces automatic
filing contracts with unclassified-list visibility, absence from the tree, preserved manual
placement and neutralized historical jobs.
The deferred-contraction scenarios for Goals and Agents remain reproducible in the
historical upgrader tests, which check
preservation of post-transfer writes, history, and revocations during recovery.
`app/agent/tests/test_dbadmin.py` covers the initial import
and one completed by a published binary, including after staging its journal again.
`app/memory/tests/test_source_projection.py` also checks that linking or removing a derived
Goal projection preserves its edit revision and history metadata: an already open edit can
save, while a genuinely stale edit is still rejected.

This catalogue locates existing evidence before a contract changes. It describes
guarantees covered by suites; their presence does not mean they have run on your checkout.
For commands and the scope of their results, see the [testing method](testing.md).

## Memory evidence quality

`app/memory/tests/test_evidence_quality.py` protects complementary facts, negations,
amounts and dates when equivalence is unconfirmed; generated Work attribution; useful
memory under calendar saturation; accessible conflicts and same-origin receipt grouping.
Existing acquisition tests retain exact deduplication, positive decisions and replay.
`tests/test_document_analysis.py` reuses the same acquired analysis through a direct,
child or delegated Work without another provider call. The conversation benchmark
separates retrieval from injection; real-model qualification is a separate opt-in
campaign that records provider failures explicitly.

`app/memory/tests/test_conversation_recall.py` exercises French/English follow-ups without
embeddings, explicit topic changes, non-human messages and query limits. 360 generated
histories verify bounds and independence of named work items. Four simultaneous searches use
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
parameters and clearing behavior; `execution.spec.mjs` covers mutually exclusive Work filters.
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
protection, terminal work states and opening a conversation without a custom context menu.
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
Work citations open and reopen in a modal without navigation in reading and editing modes.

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

`tests/test_module_loading.py` checks required Work imports, several loading orders and injected
jobs, including Process refresh. The LLM embedding, Services search and Memory suites protect index
identity and fallbacks. Scenarios in `app/memory/tests/test_mcp.py` use `file_search`/`file_read`
for permissions, contact context and bounded reads; retired MCP wrappers no longer stand in for
the actual path.

`test_inline_content` covers native text transfer into SQL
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

`app/share/tests/test_sharing.py` reconstructs historical ACLs. Replaying a batch of
historical Processes with their grants and tombstones is part of the
historical upgrader tests.
`library-roots.spec.mjs` and `library-icons.spec.mjs` use the shared document library rather
than the retired Dataset screen.

`app/document/tests/test_typed_documents.py` checks the common library filtered by type,
one JSON identity, permissions, server rejection of invalid content and restoration of
exact bytes without restoring current metadata. Migration scenarios preserve contents,
revisions, authors, sharing and descriptions; replay does not restore revoked access and
obsolete projection placements cannot widen permissions. Collisions with an unrelated
Text document are rejected without content loss.

`make tests-upgrade` populates the previous binary with a Text document, permissions and
an attachment, plus a Dataset and its revision. It checks APIs and access denials after
Rust convergence, repeated synchronization and restoration with the previous binary.

For the Python sources, run `UPGRADE_FROM=0.3.1 make tests-upgrade` and
`UPGRADE_FROM=9d41762d make tests-upgrade` (last Python `main`). These drills
execute `make update` on disposable sites with embedded or external PostgreSQL.
For the last Python `main`, they also check that a paused work item retains
its phase and pause reason. They compare completed work, identities,
permissions and files and check the
original session through the gateway. The Code and Browser executors must
accept their original credentials after migration and replay. The drills
check refusal on a live site, with a different key or with an empty external
database. They exercise recovery from real DbAdmin lock contention and from
an interruption immediately before or after removing the Python container.

The historical upgrader tests document
qualification of intermediate schemas, Memory separation and interruption after expansion.
The archived `test_typed_document_upgrade.py` covered retention of a binary file referenced by a revision.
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
permissions, revisions and restoration. `e2e/specs/datasets.spec.mjs` exercises the assembled editor.
Contraction of old Dataset tables, Document references and interruption with a legacy Process
cycle are part of the historical upgrader tests.
Memory and Process
suites preserve consent, concurrent quotas, access revocation, historical profiles and
engine integration. HTML input and
collection remain covered by document application tests.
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

`test_run_execution_state` verifies atomic functional data and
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

`test_catalogue_performance` measures authorized lists against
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
to scoped work items/runs, without loading private execution state or traces. It preserves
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

`test_native_bpmn` exercises compilation, expressions,
actual Documents/grants/Datasets, Work admission recovery, human/orphan permissions,
FOR/WHILE, joins, stopping on the first error, debugger and current-content calls. Services and PostgreSQL
remain real; harness responses are synthetic. Lab campaigns admit and observe actual
Runs without external mocks. `front/browser-tests/native-processes.spec.mjs` mounts
actual components with synthetic HTTP responses for graph connections/keyboard,
read-only access, retained drafts and expected-revision saves. Existing Dataset/sharing
suites protect shared consumers. These suites alone do not qualify real harness/n8n effects.
`e2e/specs/native-processes.spec.mjs` exercises the assembled application: visual edits,
saving, actual Work admission, live completion, persistent Dataset and a Run graph that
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
consuming the reply, a second question in the next Work, process pause, an engine restart and
exactly one final notification. Tests also protect old references, concurrent withdrawal,
rollback and a delegated activity that still exchanges messages in the launch conversation.

`test_n8n_qualification_maps_a_result_between_two_native_runs` uses
`qualification-cycle.json`, imported and published on a
disposable n8n instance. From the test container, `QUALIFY_N8N_URL` points to that instance
and `QUALIFY_N8N_TOKEN_FILE` names a private file containing a key with workflow and
execution read access. Two BPMN runs surround the n8n execution and verify its variable
transformation, denial for an unrelated agent, and admission after an early read.
Local tests also cover five loop levels and pagination over 505 occurrences.
Assembled Chromium journeys execute a code work, followed by a code IF or the human
False button in Chat for historical definitions. Component tests cover both handles and
preserved processing when moving between actors.
Actors survive XML round trips; human/agent type inversions are rejected. Coverage checks
the actual assigned agent and writable run-data access, human waiting, another user's denial,
deactivation, repeated replies and cancellation. Components build from Start,
insert through handles while retaining conditions, and filter compatible actors. Human drafts
survive network errors. Synthetic light/dark/mobile captures support visual inspection without
freezing presentation. The human E2E journey inserts through a handle, saves, launches,
answers from the assignee's inbox and checks that the Run resumes to completion.
Dragging changes agent/human assignments on release, preserves work types and flows,
refuses incompatible lanes, and cancels on Escape or edit revocation. The assembled journey
checks assignment after saving, reloading and launching.
Business JSON and attachments are shared by all work items in one Run. Tests exercise File Sharing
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
available from the file area. `test_workspaces` verifies
registration outside a conversation, deduplication and repository-specific access rights.

`test_repository_listing` covers bounded SFTP discovery,
home-relative paths, worktrees, symbolic links and partial results.
`test_workspaces` also covers owner-only discovery, HTTP denials
outside the discussion and explicit linking without starting the IDE.
`front/browser-tests/chat-code-workspace.spec.mjs` exercises opening from the list without
an agent message, keyboard and mobile use, retry, partial results and late responses.

`test_workspaces` uses real PostgreSQL for exact grants,
deduplication, ticket expiry, revocation and changed-target refusal.
Console deployment covers management permissions, tunnel verification before publishing
encrypted parameters, rights changing during installation and URI preservation for unchanged
checkouts. Manual and automatic updates stop editor sessions after verifying the new release,
even if the previous editor does not respond. Tests check profile preservation and
revocation of those sessions' tickets and cookies.
`front/browser-tests/console-recovery.spec.mjs`
covers direct deployment without a prior SSH test in the dialog, explained global configuration
blocks, retry, late responses and saving without returning or clearing the credential.
The journey through `ConnectionList` and its real form checks that Test and Deploy preserve
saved activation across unsaved changes, cancellation and reopening, for both active and
intentionally inactive Consoles.
Pane coverage also checks Galaris theme changes without an IDE synchronization API,
delayed responses and explicit navigation without replacing buffers. Native qualification
exercises file diffs and staged/unstaged views. Automatic maintenance selects only active,
configured external Consoles and preserves access parameters. The legacy fallback retains
its own session checks when it cannot migrate to the new helper. Recognized remote failures report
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
silent recovery, draft preservation until a confirmed reload, access denial and sequence/room
isolation with explicit IDE fixtures.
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
[September 10 review](../../../_bmad-output/audits/2026-09-10-functional-tests.md) records replacements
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
`tests/test_embedded_claude_voice.py` checks that the work item harness assignment leaves voice routing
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

`test_image_mcp` covers image references as a URI, a list, or a
JSON-encoded list, temporary cleanup, and filenames matching the native format without
conversion or overwriting a neighboring file. The workflow in
`test_document_resources` generates a synthetic PNG, copies it as an
attachment, embeds it in a document, and checks reader permissions.

`make tests-rust ARGS=native_image` checks model aliases, native size selection and outgoing
requests. The OpenRouter cases cover per-endpoint capabilities, an unavailable catalog and
an explicit resolution rejection. Only an explicit resolution rejection allows another
attempt with the same model, aspect ratio and reference images.

`make tests-rust ARGS=postgres_mcp_authorized_reads_use_live_agent_service_and_token_scope`
exercises `image_generate` with simulated HTTP providers. The scenario checks authorization,
compares the reported dimensions with the stored PNG and replays the request without
triggering another generation.

`test_native_facade` verifies MCP file delivery to a human, with and
without a work item, using independent PostgreSQL transactions: room synchronization does not block
its own receipt, and both bytes and the message remain readable. It uses `committed_database`;
savepoints sharing one connection would conceal this lock failure.

Document analysis belongs to `app.llm` and creates no business-process definition or run.
`test_document_analysis` protects this separation, recovery of 500-page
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
new inference, and checks agent/Work/URI isolation, obsolete versions and late receipts.
`test_conversation_memory` protects audio-only capture, attribution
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

`app/work/tests/test_galaris_isolation.py` verifies refused delegation to and from the identified
assistant, including renaming, administrative callers, inherited origins and already queued
Work items before inference. Human requests and same-agent steps remain admitted.
`app/messenger/tests/test_contact_access.py` covers both transport directions, rooms, files and
invitations under none/team/all scopes. `app/agent/tests/test_default_agent.py` verifies maximum
installation permissions and preservation of later human restrictions during synchronization.

Agent is documented in [agent-admin.md](agent-admin.md).
`test_team_directory` protects the shared read-only directory:
empty and homonymous teams, current counts, overlapping human/agent IDs, literal searches
and filters, inactive accounts and soft deletions, fresh reads after removal, and pagination
without omissions after actual Harness history compaction. Real MCP server calls for the
internal and Hermes runtimes verify access without administrative delegation, conversation
exposure, argument validation and function revocation/reactivation on the same server.
`test_tools` traverses synthetic directories of 16 and 63 agents,
including small pages and an empty directory, after actual Harness history compaction.
It verifies every identity and URI, continuation to the end without omissions or duplicates,
and rejection of invalid parameters before data access. This replaces the sequential LLM
resolution check: the compact directory no longer resolves each profile's model;
that detailed read remains in `agent_get`.
`test_avatars` checks JPEG storage within 500 × 500 pixels,
proportions, no enlargement, EXIF orientation and transparency.
Its HTTP journey replaces a synthetic PNG over 8 MiB with a compact JPEG,
then verifies that an invalid replacement preserves the avatar and its revision.
`test_avatar_generation` checks human generation through the default
LLM profile, management permissions, unavailable models, and preservation of avatars after
errors or concurrent changes. The button journey in `e2e/specs/agent-admin.spec.mjs` checks
display and reopening with a synthetic provider; `front/browser-tests/agents.spec.mjs`
checks retry and late responses.
`test_agent_admin` protects CRUD without an HTTP human context,
manager scope, system services, human-only delegation, the exact 31 functions and live
revocation on a mounted MCP server. Direct calls without Processes cover valid images, uncertain provider
outcomes, revocation, changed profiles, late avatars, deletion and authorization replay without resubmission.
`test_dbadmin` verifies targeted purging of obsolete avatar workflows,
including jobs and events, while preserving business processes and settling waiting work items.
`e2e/specs/agent-admin.spec.mjs` checks creation and two successive portraits displayed after
Vue navigation without a full reload, a renamed title and refusal after revocation,
using a synthetic provider.
`front/browser-tests/agents.spec.mjs` delays an older catalogue response, then verifies
that it cannot remove the current catalogue's portrait and that its temporary URL is released.

`front/browser-tests/agents.spec.mjs` also exercises the agent form during a harness
switch. An active work item prevents any write, including when other work items are paused.
Closing the dialog preserves paused work items. When paused work items are the only blockers,
confirmation terminates them before saving. The journey also covers switching with
no blocking work items and preventing a save when the blocker check fails.

The Rust filter `postgres_work_http_explicit_exec_reopens_historical` checks this
confirmation while the scheduler reviews a pending approval. Termination must
succeed, invalidate the request and prevent a late answer from restarting the work.
The `postgres_harness_catalogue_keeps_disabled_selections` filter revokes the
manager’s API token during the blocker check. The API must reject the termination
with HTTP 401 and leave the work item paused.

The synthetic `planner_boundaries_corpus.json` contains 24 granularity cases:
ordered collections, partial recovery, unknown sizes, small batches, complex coherent work items,
forced PLAN, explicitly requested written plans and clarification. Import it with
`scripts/import_lab_reference.py --corpus planner-boundaries --install`.
`test_reference_corpus.py` checks authenticated import, persistence and contracts.
References are semantic examples; `acceptance_by_case` distinguishes empty plans,
fragmented coherent work items and missed collections. Quality requires real inference and
reviewing actual plans, beyond these model-free tests.
`test_evaluation` rejects an output without a brief or executable
steps, or mixing a plan with clarification, as a critical failure. Generation and review
success fixtures therefore contain executable plans.
`test_protocol_inference` reproduces a provider `response.failed` containing
an empty tool call: the inference and its trace remain failed for both streaming and JSON
responses, instead of accepting the tool call as a plan.

## Work organization and planning

`test_conversation_dispatch` protects conversation-only preanalysis
gated by Decision configuration: exact references, answers versus progress, independent new
launches, incomplete context, failure and cancellation. `test_decision_workflows`
uses real profile resolution and durable conversation inference, replacing only provider HTTP.
The controller scenario in `test_conversation_prompt` checks prompt
injection, attachments and executor responsibility without analysis. These tests measure
neither semantic quality nor latency with a real model.

`test_execution_scope` checks out-of-scope writes rejected before any
effect, a cause distinct from invalid arguments, MCP delivery to the model with and without
a checkpoint, and success after a sourced amendment. The external-evidence test in
`test_execution_evidence` prevents forging this diagnostic as native
evidence. These journeys use synthetic models; they do not qualify a real provider's
compliance with the instruction not to retry.

`test_planner_collections` covers repeated work: small mechanical batches
of up to five known items in one leaf without discovery or replanning, decomposition of
substantial work or oversized/unknown batches, one work item per collection item,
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

`test_work_organization` protects organization selection in the
existing inference, waiting without execution, expiry and late answers.
Its PostgreSQL scenario covers two organization clarification rounds followed by resumption,
rejecting older replies; another case protects answers received during delivery.
`test_scheduler` checks that these failures finish without automatic
retry from routing onward, retaining diagnostics and releasing the lease.
`test_work_tracking` checks PostgreSQL milestone recovery,
concurrent writes, revisions, ownership, pauses, idempotency and checkpoint preservation,
including an execution checkpoint between reading and updating progress.
These tests also check persistence and justified reopening of optional omissions, rejection
of skipped required milestones, and progress over applicable milestones only.
`test_executor_lifecycle` checks that an explicitly blocked required
milestone prevents success and automatic retry while preserving the report and costs;
a rejected or omitted optional note does not fail the main reply.
`test_resource_service` checks complete snapshot exports containing
historical markers, both creation and replacement; abbreviated content supplied by the model
is still rejected on writes.
Import the synthetic `work_organization_corpus.json` with
`scripts/import_lab_reference.py --corpus work-organization --install`. Its eight cases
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
files when approaching and reopening them. Zoom keeps markers for off-screen neighbors
and progressively reveals crowded branches without drawing links to omitted children.
`graph3dChildren.test.mjs` checks bounded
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

`test_api_read_cost` opens and reopens Documents through HTTP with 1 then
1,000 revisions: fresh current content without materializing history, readable older versions
and bounded pagination. It also measures identity, Agents, the library, owners and Goal
cycles, then checks denials after manager reassignment and role removal.
`app/messenger/tests/test_contact_access.py` checks `services.management_scope` at direct-send,
room and incoming boundaries, immediate revocation, connection isolation and independent
human rights. `test_mcp_routing.py` also covers internal requests, denial before Work creation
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
`app/work/tests/test_tree_performance.py` exercises pause and resume of a tree against a real
database, preserving other waiting reasons and leaving completed work items unchanged.
Lab comparisons retain ambiguity checks with a page-size-independent query budget in
`app/lab/tests/test_comparison.py`. Vector searches remain exact; duplicate counts and pages
share their computation within one SQL snapshot.
`app/memory/tests/test_vector_read_cost.py` compares results with a known synthetic vector
corpus and verifies owner isolation. `app/work/tests/test_list_plan.py` compares buffers
for the same page over 20,000 work items, with and without the temporal indexes, exclusively
inside the ephemeral database.

`app/work/tests/test_agent_run_trace.py` protects generated argument activity without a
visible result, run isolation and preserved receipts. `activity.test.mjs` and the silence
scenario in `front/browser-tests/execution.spec.mjs` verify the warning after inactivity,
its removal when motion resumes, and its absence during declared waits or unavailable reads.
The warning does not interrupt execution.

Recovery scenarios in the same file verify the manual command, errors and refusals,
duplicate-click prevention and late-response isolation after Work, run or attempt changes
and reopening. `app/work/tests/test_call_recovery.py` covers the durable command, versions,
HTTP permissions and delivery only by the current lease owner.
`app/harness/tests/test_call_recovery.py` verifies call closure before recovery, preservation
of completed effects and the original budget, and refusal to interrupt an active tool.
The silence journey in `e2e/specs/chat.spec.mjs` exercises the assembled conversation,
real PostgreSQL, scheduler and internal harness with a synthetic provider: current attempt preserved,
the same Work, call closure followed by guided recovery and a durable result.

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
synthetic HTTP provider: work items from the same round retain independent rotation,
runs without a work item or round retain their owner, and direct dialogues keep their
protected capacity and text/voice identities. Each journey covers both durable
inference and direct text calls.
Process, server-owned source, agent, restored requester and authenticated user
ownership use the same scenario. Traces preserve the requester of each call.
A server-owned source derived from a round remains background work.

`test_embedded_claude_lineage` uses the OpenAI-compatible agent API in
JSON and SSE modes with both embedded harnesses. The scenario checks the result,
the requester-scoped session, a single stream ending, and the match between provider
receipts and the work item’s dispatch and execution attempts.

The journal and streaming checks include
`test_reasoning_guard` (irregular fragments, replayed snapshots,
no false positive on a fragmented word) and `test_capture`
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
`front/app/work/aiResult.test.mjs` preserves block order when merging long traces,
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

`test_profile_gateway` keeps Work, model or run references in external-client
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

Work activity during tool-argument generation is covered by
`app/harness/tests/test_message_fragments.py` and `test_executor_streaming.py`:
durable progress without a fabricated tool result, timeout for silent streams and empty
deltas. The progress scenario distinguishes text, fragmented reasoning and actual tools:
reasoning fragments do not force one save each, while block completion stays immediate.
`app/agent/tests/test_message_contracts.py` retains one `tools_used` occurrence per invocation,
including fragmented messages and repeated calls to the same tool.
`app/work/tests/test_run_events.py` checks the same confidential-argument and result
redaction in live previews and serialized Work snapshots, including `work.update`.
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
`app/work/tests/test_scheduler.py` protects discussion priority over calendar and Goal work,
including age, fairness, delivery context, fast resumptions and reserved interactive capacity.
`test_work_service.py` checks trigger provenance through new calendar delegated work items and delegations
without losing their own data.
It also checks round admission while a Chat update locks its Room, without
periodic recovery. The serialization scenario in
`app/conversation/tests/test_service.py` uses simultaneous claims on separate
connections and preserves the successor's inputs.

These scenarios also cover graceful shutdown during dispatch, history, attachments and Work
preparation, and repeated lease expirations without exhausting the actual failure budget.
Confirmed checkpoints are retained; stale tokens, uncertain or unreadable journals and delivery
without a receipt cannot trigger replay. Persisted Messenger receipts are linked without
resending. Harness cancellation, checkpoint and interruption suites verify history recovery
and the absence of duplicate effects.
`test_runtime_cancellation.py` also uses a real FastMCP server/client: cancellation before
or after an effect keeps the call pending; idempotent recovery precedes another model
decision, preserves arguments and identity, and skips completed results from the batch.
A non-idempotent mutation without a receipt remains blocked.

Document structure (#168) is covered by `test_document_structure`:
one memory companion per attachment, mandatory image-description persistence, deterministic
projection without models, recursive folder visibility derived from readable documents, and
separate personal classifications. Scenarios use PostgreSQL, including concurrent connections
and stale Dream replay. `memory.spec.mjs` checks open-view invalidation and rejection of a
response started before access revocation.
The same scenarios cover attachments whose document has no graph reference:
canonical source access and revocation, Dream text/PDF/image/video acquisition,
preserved revisions and recovery without recreating that reference.

The [12 September campaign](../../../_bmad-output/audits/2026-09-12-functional-regressions.md)
strengthens Process admission and recovery, media billing and delivery, evaluation
publication, sessions, resource limits and DbAdmin synchronization. Reproduced defects
are linked to current Rust tests in `_bmad-output/regressions.json`, which retains the names
of mutations from the historical campaign.
For n8n, the synthetic provider waits for both import requests to observe the missing
execution before responding. Both responses must identify the same PostgreSQL row.
A repeat request must reuse the local record and a different workflow must be rejected.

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
outside-scope rejection, team catalogue access and denied uploads/deletions. The session-race
journeys exercise page-owned Document invalidation subscriptions and create Memory and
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
| Message → work | Source request and attachments survive an incomplete summary; context supplements them without downstream history. Redelivery retrieves admitted work without duplicating or rewriting it | `test_journal`, `test_work_admission`, `test_work_objective.py`, `test_service.py` |
| Dossier approval | The prompt preserves the chat language; the authorized participant can answer numerically without an LLM round, or use an interpreted choice; DbAdmin repairs legacy recipients without approving | `test_topic_classification`, `test_service_incoming`, `front/app/chat/services/chatService.test.mjs` |
| Work → conversation | A durable completion delivers once and survives reload | `test_service`, `e2e/specs/chat.spec.mjs` |
| Activity and recovery | The round's terminal result takes precedence over attempt errors; unavailable choices do not revoke selection and a new search permits recovery | `test_monitoring_service`, `front/browser-tests/execution.spec.mjs`, `front/browser-tests/topics.spec.mjs` |
| Choices loaded on demand | Empty agent/topic selectors load nothing before opening; cancellation, agent changes and closing do not create false errors; actual failures remain visible and a new search allows retry | `front/browser-tests/filter-loading.spec.mjs`, `front/browser-tests/goals.spec.mjs`, `front/browser-tests/topics.spec.mjs`, `front/core/api.test.mjs` |
| Process → waiting work | An authenticated callback releases the wait; duplicates and late events preserve the outcome | `test_recovery`, `test_worker_concurrency.py` |
| Process → human → messaging | Private internal or external request, plain JSON reply converted to typed values, file-only message with source URI, retried delivery failure, rejection of another sender or a late reply; unrelated messages never complete the activity. An AI activity waits without an auxiliary Work, resumes even after an early answer, and preserves user holds; historical waits are retired, duplicates stay idempotent, and the Dataset and final message are preserved | `test_human_messaging`, `test_activity_controls`, `test_conversation_prompt`, `e2e/specs/native-processes.spec.mjs` |
| Document → file → agent | Content, revision, canonical URIs and ACLs agree across readers and writers | `test_editorial_html`, `test_resource_service`, `e2e/specs/editorial-html.spec.mjs` |
| Datasets and document compatibility | Shared library, Text/Data creation and type filtering, native `data://` identity, exact JSON source and errors without extra resources/revisions; independent rights/history, copy/restore and conflicts; legacy aliases and invalid drafts preserved. Data journeys use the common Document editor | `test_dataset_documents`, `test_document_library.py`, `test_datasets`, `front/browser-tests/dataset-documents.spec.mjs`, `e2e/specs/dataset-documents.spec.mjs`, `e2e/specs/datasets.spec.mjs` |
| Interactive document HTML | Ordinary HTML forms using shared Datasets, viewer ACLs and personal revision-bound consent; revocation, unapproved cross-Dataset copies, JSON validation and quotas across workers; editable prose and usual toolbar, without a document Source view; static print/PDF with resource filtering; isolation, WebRTC, bridge saturation and late responses | `test_document_apps`, `front/browser-tests/document-apps.spec.mjs`, `e2e/specs/document-apps.spec.mjs` |
| Restart / concurrency | Stale workers cannot replace current owners; ambiguous effects are not blindly replayed | `test_active_lease`, `test_checkpoint`, `test_durable_concurrency` |
| Lost tool acknowledgement | An SSH command remains unique after a lost response and PostgreSQL reload; MCP timeouts after effects block replay; retry preserves the journal | `make tests-recovery`, `test_ssh_checkpoint_recovery`, `test_execution_evidence`, `test_durable_operations` |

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
`app/work/tests/test_collab.py` preserves the identity of equally labelled children, waits
for their results before success and consumes results once during concurrent wakeups.
API authorization decisions also resolve Chat choices already being processed
(`test_action_authorizations.py`), and replies preserve their language (`test_native_facade.py`).
Document journeys exercise native photos in the sandbox, retry after denial and cancellation
of loads from an older revision (`document-apps.spec.mjs`).

`app/conversation/tests/test_service.py` covers repeated conversational stops of active,
successful, and failed work items: terminal results, causes, and revisions are preserved, and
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
routes without LLM calls, AI `END` results, forced and inferred Work routes, visible HTML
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
`test_dispatcher_inference`: a human round produces `EXEC standard` without an LLM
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
of a single-choice Work decision without an LLM call; `test_registry.py` protects historical
decision recovery. The Lab checks the same pairs through `test_contracts_and_passes.py`.

The synthetic `dispatcher_boundaries_corpus.json` corpus, imported with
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

`test_prompt_tree` verifies that the document revision policy reaches
Work, text and voice executors, including with a custom personality and without a loaded skill.
The same guarantee covers direct URI use and actual authorization states.
It also covers guidance to use relevant memories and personal or library skills without
loading the full guide into the foundation. The `core/params` tests cover canonical sources
and preservation of customizations when a packaged default changes.
The judgement scenario in `app/goal/tests/test_goal_runner.py` checks that the configured prompt
reaches inference and that resetting it restores the default. The scenario in
`app/lab/tests/test_evaluation.py` checks that each new tracking dataset copies that value
without changing previous datasets. Parameter authorization checks and the shared prompt-editing
journey also cover this setting in **Preferences → Instructions**.
`app/conversation/tests/test_work_objective.py` verifies delivery to objective preparation
without imposing an unrequested browser method. The authorization-wait scenario in
`app/work/tests/test_agent_run_trace.py` also verifies, in the database, that resumed success
or failure clears old request UUIDs from current data while preserving the historical attempt.
This proves instruction delivery; it does not measure a model's editorial quality after
successive updates to the same document.

`test_plan_derives_intermediate_and_final_delivery_policies` also verifies that the generation
schema requires executable-step fields while historical plans remain readable. Lab checks
every leaf's tools, including inside groups: with a supplied catalog, a leaf without tools or
with an unavailable function cannot qualify. These checks prove neither model choices nor
business effects; real-model comparisons retain outputs and criteria separately from
deterministic tests.

`test_executor_outcomes` protects useful effects: the effective inventory,
valid native arguments, matching tool receipts, refused writes, causal order, revisions and
retained contributions, exact JSON values and no unnecessary creation. A real DB/SDK scenario
requires a failing verdict despite a judge score of 100% when the requested effect is missing.
`test_reference_corpus.py` imports and reads the 24 synthetic FR/EN cases and six decision
controls through authenticated HTTP contracts. These distinguish an unmade human choice,
an already recorded decision and a prerequisite fact to read before asking;
`test_synthetic_datasets.py` preserves generation. The
eight transfer scenarios add new wording and an unavailable prerequisite; two resumption cases
preserve a human reply received after older tracking. Import preserves
`goal_referrer_type`; explicit Goal Work cases receive the cycle contract, without injecting
it into other work items, conversation or voice. `app/goal/tests/test_goal_runner.py` also protects
delivery to real work items with a human or agent referrer; `test_referrer_wait.py` exercises waiting,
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

Browser specifications are in `front/browser-tests/`.

`test_scheduler.py` verifies admission of a new internal-harness Work with one or four active
Work items for the same agent; the external harness keeps its separate limit.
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

`file-indexing.spec.mjs` and `useWorkActivity.test.mjs` verify that a hidden minute triggers
no periodic reads, then returning immediately reconciles data without interrupting live
messages. The streaming E2E journey attaches local preparation, first output, durable
handoff and traffic-by-type measurements; they do not qualify remote provider latency.

`front/browser-tests/topic-detail.spec.mjs` checks desktop and mobile dossier target dialogs
for work items, conversations, documents, Datasets and memories in their dedicated tab, including keyboard activation,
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
reassignment, assignment editors for work items and text/voice conversations, and merge targets.
The `+` button requires `TOPIC_EDIT` and `AGENT_MANAGE_ALL`, matching the global-topic creation
API. Readonly and disabled fields cannot create topics. Work and text/voice history filters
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

The Documents tool `document_show` is covered by `test_document_show`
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
| `core.user` | Login, MFA, concurrent refresh, revocation and last administrator | `test_user_flow`, `test_refresh_concurrency.py`, `test_admin_invariants.py`, `e2e/specs/session-races.spec.mjs` |
| Public registration | A single initial administrator even under concurrent signup; subsequent signup disabled by default and configurable without granting permissions; closed page, network errors and late responses | `test_registration_policy`, `test_runtime_preferences`, `front/browser-tests/registration.spec.mjs` |
| `core.authorize` | Actual router and resource access denial; JSON, query and form data cannot replace server rules or path identities, including when creating MCP credentials | `test_route_security`, `test_resource_rules.py`, `test_assertions.py`, `test_guard_policy_parameters.py` |
| `core.params` | Retain custom values or explicitly adopt new defaults; keep every setting accessible after expanding sections, preserving drafts and permissions on desktop and mobile | `test_services`, `test_dbadmin.py`, `front/browser-tests/preferences.spec.mjs`, `params-layout.spec.mjs` |
| Installation and restart | Initialize with `make update`, preserve containers and the DbAdmin run count across stop and start, and block startup after an interrupted migration | `make tests-install`, `make tests-update` |
| Rust DbAdmin | Lossless convergence, dependency ordering, preservation of defaults, owners and grants, and retry after failure or lock contention | `make tests-rust-dbadmin`, `make tests-rust-upgrade`, `make tests-backup`, `make tests-upgrade` |
| Initial titles | Seed a fresh database once; preserve later changes to labels and genders, additions and deletions, even when every row is removed | `test_dbadmin` |
| Translated titles | Translate seeded keys in the frontend, preserve them when saving without renaming, and keep custom labels literal | `front/browser-tests/agents.spec.mjs` |
| DB / runtime | Isolated sessions, concurrency, timeout and cleanup | `test_database_context`, `test_runtime_timeouts.py`, `test_durable_concurrency` |
| i18n / navigation / API | Consistent catalogs, authorized navigation and responses bound to the correct account/request | `make typecheck`, `front/core/api.test.mjs`, `front/browser-tests/lab-access.spec.mjs`, `e2e/specs/session-races.spec.mjs` |
| Content / previews / files | Edit, read and print without corruption or unintended execution; adapt page width automatically to the container, including fullscreen and read-only views, while preserving content and the manual preference; release attachments | `test_rich_text`, `test_conversion`, `front/browser-tests/rich-text.spec.mjs`, `document-print.spec.mjs`, `document-layout.spec.mjs`, `model3d.spec.mjs` |
| Document shortcuts | Chromium, Firefox and WebKit qualification: headings, alignment, superscript/subscript, undo/redo, lists, tables and nonbreaking characters; distinguish Ctrl+Alt, AltGr and simulated Option characters; preserve selection, links, navigation, focus and fullscreen; open help and print read-only content without changes; scroll help without covering its title; protect rich-text and Source fields; save and reopen content. Native Windows/macOS keyboard layouts remain outside the Linux runner | `front/browser-tests/document-shortcuts.spec.mjs`, `e2e/specs/editorial-html.spec.mjs` |
| PWA / release | Automatically reload tabs after a failed deployment while preserving the session and conversation; qualify exact release images, backups and restoration | `e2e/specs/pwa.spec.mjs`, `back/core/release/tests.rs`, `make tests-release`, `make tests-restore` |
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
`core/authorize/tests/test_domain_authorization.py`; obsolete `WORK_ACCESS/EDIT` monitoring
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

Bridge suites are under `back/bridge/`. Shared messaging and process rules
belong in their canonical domains. Network doubles prove local requests, conversions,
denials and retries, not delivery to a real remote account.

Other declared providers are `openrouter`, `mammouth`, `anthropic`, `deepseek`, `fireworks`,
`groq`, `mistral`, `models_dev`, `together`, `cerebras`, `google`, `xai`, `nvidia`, `huggingface`,
`cohere`, `perplexity`, `elevenlabs`, `sunoapi`, `azure_speech`, and `ollama`.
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

Coverage: `test_user`, `front/browser-tests/preferences.spec.mjs`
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

- `test_goal_folders`: tracking appears in the unclassified list,
  outside the tree and its root; manual placement survives Goal renames and old jobs have no
  effects. Automatic filing guarantees are retired.
- `test_document_classification`: private tags, read-only classification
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
  `test_bulk_moves` covers complete batches, ordering, access,
  atomic conflicts and cycles, and compares SQL work before/after.
  `e2e/specs/document-topics.spec.mjs` also checks batch ownership transfer and navigation
  against the real backend.
- `front/browser-tests/document-topics.spec.mjs`: mounted rows and loaded branches survive
  tag changes and tab switches without rereading unrelated branches; multiple selection,
  topic/owner moves, tag merging/deletion with conflict recovery, and topic menus.
  `test_topic_library` checks targeted reads with current access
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
- `test_goal_folders`: historical jobs no longer recreate folders.
  `test_document_structure.py` verifies that an attachment description notifies only its memory.
- `e2e/specs/document-refresh.spec.mjs`: remote API edits and real websocket events refresh only
  the affected folder and visible page while preserving rows in the tree and list.
- `e2e/specs/resource-sharing.spec.mjs`: Document/Process sharing across two sessions,
  a recipient without administrator privileges, reading then editing without resharing,
  mobile reload, reopening and revocation. `app/share/tests/test_concurrency.py`
  checks conflicts across PostgreSQL connections and independent resource locks.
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

`test_memory_urls` checks the sole URL association table,
text and binary byte SHA-256 on the node, the nullable primary URL column, stability,
moves and deletions. Its PostgreSQL transition covers rollback, replay and removal
of the legacy catalogue column.
Losing the last resource erases its Memory item, content and vector index; other URIs,
temporary outages and rollbacks preserve Memory. `app/dataset/tests/test_datasets.py`
covers erasure of migrated projections without losing Dataset history, including
transactional rollback.

`test_file_catalogue` verifies encounters, agent and binding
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
`test_file_catalogue_scale` qualifies synthetic catalogues of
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

`app/conversation/tests/test_work_objective.py` and `test_service.py` also cover tracking
document resolution for a continuation: quote provenance, write-only grants, durable
admission, and child inheritance without scope expansion.

`app/agent/tests/test_execution_scope.py` and `app/work/tests/test_execution_scope.py`
check inheritance without widening, amendments through the port, unknown versions,
plan coverage and target provenance. The real wrapper persists refusal before effects,
including an amendment during authorization. Decisions survive tool rollback, preserve
checkpoint validity and appear in activity after rereading. `tests/test_inference_lifecycle.py`
covers preparation without calls, concurrent start, idempotent receipts, stale revisions,
global deadlines during preparation/execution/pause and partial output.
`app/work/tests/test_replacement.py` freezes descendants and preserves independent work;
`app/process/tests/test_lifecycle_workflows.py` covers requested stop, late confirmation and
uncertain terminals without rewriting or replay. PostgreSQL and facades are real;
providers and remote engines are synthetic.

The same scope tests measure both preflights of a mutation call with 1 and 30 producer
Work items: read queries must remain bounded without one query per resource.
`app/work/tests/test_activity_snapshot.py` checks that a long demand does not inflate the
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

`front/browser-tests/business-references.spec.mjs` exercises Work, Goal, Topic, discussion,
text-round, voice-call and voice-turn URIs and URLs: titled paste, reversible compact
cards, preserved content, modal opening and reopening, copy, backdrop dismissal, search
recovery and obsolete responses. Activity keeps a work item detail open through query
normalization; removing its identifier, Escape, backdrop dismissal and access revocation
close it. The check waits for Quasar transitions to finish to detect delayed dismissal.
The reader also exercises its context menu and keyboard.
Work and exchange cards contain no execution body. The assembled journey lives in
`e2e/specs/business-references.spec.mjs`: copy from Activity, paste, save, reload and
Work/Topic detail modals. Identity validation and normalization are covered by
`test_rich_text`. Work-menu restrictions retain terminal mutation
denials without freezing the number of non-destructive actions.

### Self-learning and personal packages

`app/goal/tests/test_weekly_retrospective.py` covers weekly defaults, existing Goal renaming,
editable cadence, evidence windows, admission, MCP tools, idempotent writing and cycle continuation.
`goals.spec.mjs` exercises editing the cadence and pausing both tabs independently.
An invalid proposal explains which fields or evidence to correct without leaving an unresolved effect.

`app/skill/tests/test_learning.py` follows evidence-backed learning through the personal catalogue,
canonical file, Harness capabilities and projection. It covers owner isolation, thresholds,
weakening, distinct Work confirmations, replay, concurrent human edits, preserved deactivation
and commit failure without orphaned files or evidence. `test_learning_upgrade.py` covers evidence
and suspension transfer, name collisions and storage failure recovery. Contraction of the old
schema is part of the historical upgrader tests.
Former third-collection injection and DB-owned learned Markdown assertions are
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
The VNC scenario decodes two JPEGs and compares their dimensions with the metadata, then checks automatic Chat capture during sharing and the return to manual consent after disabling it.
`desktop/tests/vnc.test.ts` checks coordinate mapping, stale geometry rejection,
capture without a new frame, observation mode and repeated close requests.
A synthetic driver receives accented text, keyboard shortcuts and pointer events.
Tests check single use of each frame for input, interruption by the owner,
local revocation, input timeout and failures to release keys or buttons.
On Linux, `desktop/tests/wayland.test.ts` connects Desktop MCP calls to the native
RFB client and server. A synthetic monitor changes after a scaled click and
accented text input. After the RFB handshake, the monitor checks that the helper
has no IPv4 or IPv6 sockets. A rejected scroll must stop sharing. The Electron journey
checks that an unauthorized agent is refused before the helper starts. It grants
control from a synthetic Chat button, decodes pixels before and after typing,
stops sharing from the indicator and checks revocation while idle, on a room
change and on tab closure. The adjacent tab keeps its draft.
Both tests substitute the portal and PipeWire stream. The
`postgres_chat_text_post_reserves_one_inference` journey checks that control is
unavailable without a grant, in another room or after disabling the connection.
The Rust test `desktop_frames_require_a_complete_jpeg_matching_the_active_session` accepts a
1,601-pixel-wide frame and rejects invalid images and mismatched sessions or dimensions. `make tests-rust ARGS=postgres_services_desktop_vnc`
exercises the agent MCP endpoint and PostgreSQL relay with a simulated desktop.
The desktop opens a WebSocket on the server’s HTTP port. The test checks rejection
of a wrong device token and offline presence after disconnect.
The scenario denies clicks to the public MCP bearer and passes the JPEG
to Rig with the test private grant. A local mock
provider checks the exact image, frame metadata and tool in the request, then
calls `vnc_mouse` with fixed coordinates. The client checks that the Rig
checkpoint excludes the JPEG.
The test checks that replaying a click moves the target only once, inspects the
next screenshot and checks revocation and the absence of pixels in the receipt
and replay. It does not assess a model's ability to locate the target.
The desktop MCP journey discovers a synthetic Codex configuration, verifies explicit
sharing, calls a real `stdio` MCP, and pauses the relay when the configuration changes.
`app/services/tests/test_desktop_relay.py` covers RBAC registration, credential isolation,
dispatch across PostgreSQL connections, and revocation.
Closing the main window and using the Quit menu exercise the
confirmation for unsaved changes. Cancel preserves open drafts and confirming exits the
process. A dirty editor can still interrupt a server switch or installation restart.
Tabs retain drafts, share server cookies and open internal links. The close button and
shortcut dismiss tabs even if the page vetoes unload. Closing the last tab exits the
client without confirmation.
`page-title.spec.mjs` verifies translated navigation titles, specific page headings,
restoration and revoked access; Electron verifies background tab titles.
Spellchecking coverage verifies fr/en-US configuration and native menus with synthetic
suggestions; dictionary additions use the real Electron session. `editor-toolbar.spec.mjs`
verifies native menus in Documents and Shift+right-click access in rich-text fields,
without changing their content. Remote windows receive
neither Node nor the desktop API. Publication remains covered by
`test_release_publication`.
Synthetic tests do not qualify physical devices, Web Push or upgrading between signed
installers on a real workstation; see the [desktop guide](desktop.md).

### Frontend concurrency and consistency

`front/browser-tests/request-lifecycle.spec.mjs` verifies Voice filters during a read,
slow Conversation polling without overlap, dismissal of an ongoing purge and preservation
of a Topic form reopened while its previous save completes. The Skills journey verifies
that overlapping editor openings never mix identity and content. Store and composable tests
cover session/role changes, concurrent loading flags, file selection, catalogue invalidation,
Work timer disposal, Goal reconnection and the Agent MCP context. `topicReferences.test.mjs`
protects freshness, invalidation, coalescing and batches exceeding 500 references.

Lint tests centrally protect button conventions, accessible names, dialog dismissal,
static palette choices and observed promises in TypeScript and Vue. They do not constitute
visual validation or a complete accessibility assessment.
