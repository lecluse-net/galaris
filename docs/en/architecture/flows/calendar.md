<p align="right"><a href="../../../fr/architecture/flows/calendar.md">Français</a> · <strong>English</strong></p>

# Local agenda, providers and action execution

`app.calendar` owns the canonical model for internal and external calendars. Each user and
each agent has a system **Agenda** (`calendar`) created automatically without an external account.
It cannot be disabled or deleted. Legacy additional internal agendas remain accessible, but
new ones cannot be created. `bridge.calendar` adapts CalDAV, Google Calendar, Microsoft 365 /
Outlook, iCloud and iCalendar subscriptions. Canonical events remain **iCalendar** (`VEVENT`, recurrence rules, exceptions and `VALARM`). An iCalendar
file subscription is read-only.

## Configuration and authorization

`GET /api/calendars/personal` ensures the signed-in user has a built-in calendar and returns
it first, followed by calendars from the user's active connections. A personal source has
`agent_id: null`. Connection options allow missing sources to be initialized independently.
Search and journal access follow account ownership. The `AGENT_MANAGE_ALL` privilege grants
no access to other users' personal accounts. Only agent calendars can launch work.

DbAdmin renames `agenda` to `calendar` on the existing Service row. A legacy provider using
that code receives an available `calendar-provider` code and keeps its connections.

The provider capability is `caldav.calendar`. `calendar_config.settings` holds source kind
(`caldav` by default, `ical`, `google`, `microsoft` or `icloud`), timezone and working-hour preferences. Its `param_map`
references standard connection parameters for `url`, `username`, `password` and optional
labels. Private URLs and passwords use encrypted `password` parameters, with ordinary
connection inheritance and enforced values. Agenda has no parallel credential editor.
External calendars come from these parameters and provider discovery. The API refuses
additional internal-calendar creation. The `sync_interval_hours` role references a standard
integer connection parameter shared by all its agendas, with global/local inheritance:
two hours by default, from 1 to 8760 hours. Google and Microsoft use account OAuth consent;
iCloud uses an application password. See the [Agenda journey](../../user/calendar.md) for setup.

`CALENDAR_ACCESS` or `CALENDAR_EDIT` allows users to read their own calendars and those of
agents they manage. `CALENDAR_EDIT` permits commands. Remote capabilities still constrain writes. MCP functions
retain their global/local policies and active connection. Explicit calendar identities are
checked against their agent and connection. Disabled connections/calendars are excluded from
workers. Work details retain their own authorization. Reading a resource never grants writing.

URLs, credentials, content and snapshots are encrypted at rest. Scheduling boundaries and
identities remain queryable for indexes. The bridge retains HTTPS, public-address validation
and pinning on every request/redirect, bounded responses, and no cross-origin credential forwarding.

## Model and history

- `calendar_feeds`: calendar, connection, timezone, capabilities, sync cursor and lease.
- `calendar_events`: single event or series master, encrypted iCalendar component, revision,
  remote locator and ETag. No separate `remote_object` table is required.
- `calendar_event_exceptions`: exception components with original occurrence identities.
- `calendar_event_revisions`: immutable revision snapshots, including deletion.
- `calendar_occurrences` and `calendar_projection_windows`: disposable local projections,
  indexed by calendar/date range. Long text is not copied into every occurrence.
- `calendar_actions`: local instructions, start/end anchor, signed offset, scope and lateness.
- `calendar_triggers`: action execution for an occurrence, deadline and linked Work.
- `calendar_sync_operations`: transactional write/delete outbox, versions and attempts.
- `calendar_sync_runs`: durable sync stages and failures, including failed reads.

Calendars and events use `HistoryMixin` and soft deletion. Event snapshots include exceptions.
Projection pruning never deletes events, revisions, executions or work items. DbAdmin converges
schema/system datasets; event synchronization remains a domain operation. No calendar data
migration is required: this redesign precedes the feature's first use.

## Local date-window queries

HTTP and MCP event reads and commands use the local copy. For personal calendars,
`GET /api/calendars/events` takes up to 100 `calendar_ids` without `agent_id`. The agent view
sends the selected agent's `agent_id` and calendars. Available periods are `month`, `week`,
`day` and `next30`. `month=YYYY-MM` selects another month. Explicit `start` and `end` support
navigation. Boundaries use the display
timezone and daylight-saving rules. Requests span at most one month and return every matching
event with `total`, `complete` and stale calendar identifiers, without event pagination or
silent truncation. A protective 10,000-occurrence limit requires a narrower date range.
Each occurrence uses a primary-key event lookup; the complete response supplies its own total
without a separate count. This avoids full-history joins when PostgreSQL statistics are still
incomplete after a bulk import.

Single events have permanent projections; recurrence projections cover useful windows and
are cached. Daily maintenance expires caches after thirty days under event locks, preserving
concurrent rebuilds. Browsing an old month never schedules actions or removes future deadlines.
Window responses contain compact metadata; details load full text and exceptions. Stale or
unavailable sources cannot prove that a time slot is free.

The system Agenda connection carries `services.management_scope`. Its `personal`, `team`,
and `all` levels define which calendars MCP tools can read and manage. Calls targeting another
agent's calendar use the caller's Agenda connection function permission. Each call rechecks the
scope and team membership. The caller's own external calendars retain their provider connection
for authorization. Writes and reminders use the calendar owner and the source connection.
Automatic context continues to use the agent's own calendars. Human access follows API RBAC.

Mutations require `expected_revision`. Scope is `series`, `occurrence` or `following`;
`recurrence_key` retains the original identity after rescheduling. Changing the recurrence rule
from an instance splits the series while retaining future exceptions. All-day events retain
dates and exclusive end dates; timed recurrences use explicit timezones. Excessive expansion
fails explicitly in an isolated worker, never presenting partial data as complete.

## CalDAV synchronization

A local mutation and its outbox operation are committed together. `sync_state=pending`
means local intent, not remote confirmation.

External synchronization waits for a signal or the connection's next deadline,
including after failure or interruption. Recovery runs within five minutes, or every
30 seconds while disconnected. Calendars run one at a time. A manual request has its own
`calendar_sync_runs` tracking. A lease and configuration revision fence stale responses.

CalDAV provides discovery, `sync-token` and `sync-collection`. Modified resources are fetched
in `calendar-multiget` batches. Truncated responses are continued before completing the sync.
An expired token triggers full reconciliation. iCalendar subscriptions use conditional ETag
reads where supported. Invalid/incomplete responses never advance the cursor or justify deletion.

Google and Microsoft use a complete paginated snapshot without a date limit. Series and
exceptions are imported, but writes support simple events and whole-series deletion only;
other recurring mutations fail before local writing. CalDAV retains recurrence editing.

Each CalDAV resource has a stable locator and ETag. Creates use `If-None-Match: *`;
updates/deletes use `If-Match` with a strong ETag. Lost acknowledgements are reconciled by
reading the outcome, without duplicate creation. Concurrent remote versions preserve both
contents and block writes until explicit revision-checked resolution. Errors preserve outbox
operations, progressive retry delays, and structured local evidence: calendar, run, operation,
stage, category, HTTP status and code location, without private URLs or contents.

## Actions, work items and Processes

An action can run before, at the start of, or after an event. Several actions may share a
deadline with distinct identities. Configured alarms and actions replace the default deadline
at event start. An optional Process choice is stored locally on the event and its series. At
the deadline, Agenda admits the selected Process through `app.process.facade` or a work item through
`app.agent` if the selection is empty. New internal and synchronized agendas enable actions by default, preserving
explicit deactivations. Read-only events may have local actions. work items retain ordinary tool
permissions and policies.

MCP write receipts include the event's next scheduled alarm (`next_reminder_at`) or the
specific action's next trigger (`next_trigger_at`) in UTC at write time. Null means no
future schedule of that kind was projected. Message delivery has a separate receipt.

The server remembers the delay until the next imminent deadline or lease expiry.
Relaunching an action or scheduling an imminent one wakes it after commit, even when
the calendar is closed. Idle recovery runs within five minutes, or every 15 seconds
when notifications are unavailable. Before launch it rechecks activation, revision,
occurrence and allowed lateness. Overdue actions become `skipped`.
An overdue internal alarm targeting a Work can run immediately if the event is still ahead.
Other early launches past their grace period keep the event-start fallback.
Admission uses a stable key. Work items whose admission receipts were lost are reconciled before
edits/retries/relaunches. Full event context is frozen at admission for the work item and its receipt.
Process admission records the run, its start job and the Agenda receipt in one transaction.
Agent rights are verified at admission and at Process start. A rejection is recorded as a
launch failure. `submitted` means that a work item or Process was admitted. The action is treated
when the execution succeeds.

The journal filters by event or occurrence and exposes the work item or Process run reference.
Manual relaunches use a separate key and launch number. Cancelled events do not produce new actions.

Agenda owns dated commitments and reminders. Goal owns durable outcomes and work cycles: never
copy a Goal cycle into Agenda. Reminder work items receive no implicit `goal_id`. A work item may use
its ordinary permissions to start a Process; synchronization/reminders are not Process wrappers.
