<p align="right"><a href="../../../fr/architecture/flows/dream.md">Français</a> · <strong>English</strong></p>

# Dream Flow

`app.dream` runs work that can wait for a period of inactivity. It does not create
agentic work items and never goes through a driver.

## Files, Projects and Mail event pilot

The rule registry starts empty. Each command reads a snapshot in memory.
After confirmation, `immediate` invokes a local action without querying the
database. The three priorities `high`, `normal` and `low` use the same autonomous
Dream scheduler. One transaction records the mutation and each deferred action.
Pausing Dream preserves the queue. The scheduler claims one action at the next
eligible slot. A retry never replays direct calls. Access checks remain synchronous.

Each server indexes enabled rules by event type when it installs a revision.
Commands consult the local index in publication order. Source and connection
filters still apply to each event. This cache holds no user data or grants.
The catalogue of supported types and actions is computed once per process.

Monitoring and API requests retain their authorization checks. An administrative
read checks the revision and instance status and reuses the local rules when
current. Publication wakes peers through PostgreSQL notifications. A ten-second
fallback check catches missed notifications. Before a deferred effect, Dream
checks that the rule remains active in the delivery transaction.

The `slot_available` field of `GET /api/dream/events` shows the scheduler’s
last local observation, or `null` before the first check or after it stops.
`dream.slot_available` signals initial availability and a return to idle.
Lock contention with another server leaves the last observation unchanged.
`dream.candidate_ready` signals a new admission or a manual retry.
`dream.retry_due` signals a successful claim after the automatic retry
deadline for a failed delivery. All three signals accept only `wake_dream`
at the `immediate` level. The scheduler rechecks work and calls before
applying the effect. A retry deadline can shorten the idle wait while
preserving the pause after an operation.

An effective change to `DREAM_ENABLED` through the parameters API emits
`dream.enabled` or `dream.disabled` from `params`. Disabling the scheduler
preserves deferred actions, including any branch for the disable event
itself. New claims require the scheduler to be enabled again. The same API
emits `settings.push_changed` when the Web Push delay or contact changes.
The signals carry no setting values. Equivalent writes, startup and polling
produce none of these three signals.

For one project, Dream can refresh the monitoring view once for several grants,
changes or revocations. One signal covers up to 500 consecutive eligible
`refresh_dream` requests at the same priority and ruleset revision. Each request
retains its own receipt. A `coalesced` reason indicates that the signal also
covered this request. Retries and per-user `revalidate_files` notifications
remain independent.

For HTTP uploads to an agent or a project task, `file.created` confirms file
creation. If PostgreSQL rejects the commit for an integrity constraint, the
server removes the files it just published, including multi-file uploads.
If the commit response is lost, it keeps the bytes to protect a potentially
committed write.

On a task, `attachment.unlinked` confirms that an attachment was removed.
Other tasks referencing that file retain access according to their permissions.
The `project` and `file_share` sources emit `file.deleted` when removal of the
last reference logically deletes the file. Physical cleanup may happen later.

### Sharing a PDF in a project

The first effective grant to a file emits `file.access_gained`. Revoking the
last grant emits `file.access_lost`. Both can use `revalidate_files` at the
`immediate` level to prompt affected tabs to check their access. A remaining
path to the file prevents a false loss of access.

For managed PDFs, a `normal` rule on `file.access_gained` can combine
`classify_pdf` and `summarize_pdf`. The first action suggests up to six
keywords without moving the file. The second selects up to three excerpts
of 400 characters with their page numbers. Processing stays local and makes
no model calls. A scanned PDF without a text layer yields `no_text`. A separate
`low` rule can prepare a first-page WebP thumbnail with `thumbnail_pdf`.
Suspending it leaves the other actions available.

These actions target human recipients and files declared as `application/pdf`
up to 64,000,000 bytes, subject to the storage limit. To simulate this case,
include `recipient_kind: "user"` and `media_type: "application/pdf"` alongside
the draft. Once the rule is published, Dream checks the recipient's default
role, current access and PDF digest before preparing and again before storing
each result. A retry after revocation ends in `skipped` with reason `access_lost`.

With permission to download the attachment, call
`GET /api/project/{task}/attachments/{file}/insights`. The response contains
the available `classification`, `summary` and `thumbnail` results. The file
browser can reuse the thumbnail after checking the agent's permissions.
Dream history contains no PDF excerpts.

Each newly stored result can emit `file.index.derivative_ready` from
`file_share`. Two rules that classify the same PDF may share one result.
Cache hits and rolled-back transactions produce no new event. Before a
deferred refresh Dream checks the exact derivative, fingerprint and reader
access again. Replacement yields `source_changed` and revocation yields
`access_lost`.

### Admitting a message

On the Rust server, an agent owner with both `MAIL_EDIT` and `WORK_EDIT`
can submit an authorized receipt through `POST /api/mail/inbound/{receipt_id}/admit`.
Send `{"paused":true}` to create paused Work or `{"paused":false}` to
queue it for regular execution. The request asks the agent to read and
summarize the message on its original account. It requests no outgoing mail.
The response contains `work_uri`. Two concurrent requests receive the same
link, with HTTP 201 on creation and 200 on replay. Replaying a request
leaves the Work state unchanged.

Search, approval and reading alone produce no event. Work admission, receipt
confirmation and the Dream request commit together. To refresh monitoring,
add a rule like the following to the registry. Replace `42` with the selected
Mail connection identifier.

```json
{"key":"mail.monitor","enabled":true,"event":"mail.inbound.admitted",
 "source":"mail","connection_id":42,"level":"high","actions":["refresh_dream"]}
```

Include `connection_id` in the simulated event as well. Changing the account
on the rule suspends earlier deliveries. Before requesting a refresh, Dream
checks the account, receipt, authorization and Work again. Lost access yields
`skipped` with reason `access_lost`. The signal contains no message data.
Dream never fetches a body over IMAP or creates additional Work.

### Observing a business command

The catalogue lists sources and actions available on this server. To track
task completion, select `project.task.completed` from `project`, level
`normal` and action `refresh_dream`. Start in observation mode. Setting a
child task to 100% can also complete its parent. Each task crossing that
threshold counts once. Replaying a command or saving the same progress
again does not cross the threshold again.

Payload-free business signals support immediate `wake_dream` or deferred
`refresh_dream`. The latter refreshes Dream monitoring. These signals carry
no text, account identifier or connection parameters and grant no resource
access. Producers cover specific commands. An agent operation inside a
larger transaction requires its own integration at the final commit.
Rule deliveries do not generate new `dream.run.*` signals.

A committed reservation emits `dream.run.claimed`. Entering the worker
operation emits `dream.run.started`, before any preparation. A shutdown
between those steps can leave a claim without a start. A new lease
distinguishes each subsequent attempt. Neither step proves a successful
outcome or a provider call. Deliveries for these signals include
`dream_receipt_id` for opening the receipt with monitoring privileges.
Earlier events, unrelated sources and deleted receipts have no link.

For manual maintenance on a memory item, `dream.manual_requested` indicates
that Dream recorded the request and its receipt. Open the receipt to check
the outcome. Thumbnail capture may still be running, and an admitted action
may fail. A request rejected before admission emits nothing. The autonomous
`dream.run.claimed` and `dream.run.started` stages do not apply to manual requests.

In native HTTP commands, `goal.run_requested` indicates a new run request.
Replaying a pending request does not emit it again. `goal.resumed`,
`goal.paused` and `goal.completed` track status changes. One edit can change
both cadence and referrer. Saving the same Project setting again does not
emit `project.config.updated`.

To check an unchanged save, observe `topic.updated` from source `topic`.
Edit a topic title and save it, then submit the same title with the current
revision. The counter increases once. The same applies to `memory.item.updated`
for a memory item, `lab.dataset_updated` for a Lab dataset and
`process.definition.updated` for a link to an external process. A write
rejected for a stale revision leaves the counter unchanged.

On a native Process definition, changing the title or description emits
`process.definition.updated`. A change to BPMN or its sources emits
`process.definition.revised`. Restoring a version that creates a revision
also emits `process.definition.revision_restored`. The separate
`process.definition.restored` signal means that an archived definition is
available again. Transferring ownership emits `process.definition.owner_changed`.

For Calendar reminders, follow the `calendar` source. A confirmed link to
Work or Process emits `calendar.action.submitted`. Work or Process tracks
the outcome of execution. Entering the error state emits
`calendar.action.failed` once across consecutive failures. Invalid context
can lead to `calendar.action.cancelled`, and a missed deadline can lead to
`calendar.action.skipped`. A new manual launch emits
`calendar.action.relaunched`. Reusing the same key returns that launch.

For the `connection` source, an account update emits `connection.updated` when
the agent, Service, activation or parameters change. Changing a parameter
through its dedicated endpoint emits `connection.parameter_set`. A modified
batch emits `connection.parameters_updated` once, including through account
edits. Preserving a masked secret or entering the same secret again counts
as an unchanged value. A local function permission change emits
`connection.function_policy_changed`. Adding or removing an override also
emits `connection.inheritance_changed`. Management scope, Work delegation
and Chat voice auto-answer each have separate signals.

For the `services` source, a definition change emits `service.updated`.
Setting, enforcing or clearing a global value emits
`service.global_parameters_changed` when the value or its enforcement changes.
Deliveries contain neither parameter names nor values. Keeping a masked
secret without other changes leaves the counters unchanged.

For the `chat` source, preference signals concern one room member.
`chat.room.renamed` tracks the displayed label and `chat.room.updated`
tracks the last-message display setting. Both can occur on one save.
Muting, archiving and reversing each operation have separate signals.
Monitoring does not disclose the chosen label or the member's identity.

For Documents, check the kind of link before selecting a rule.

- Uploading a file through the attachment endpoint emits
  `document.attachment_added`. Importing a pasted image also emits
  `document.image_imported` after rechecking permissions and publishing the file.
- Adding or removing an internal reference produces a signal per distinct URI.
  Data and Process links use `document.data_linked`, `document.data_unlinked`,
  `document.process_linked` and `document.process_unlinked`. Other references
  use `document.reference_added` and `document.reference_removed`.
  A link grants no read access to its target.
- Granting consent to a document application or changing its access level
  emits `document.app_permission_granted`. Revoking existing consent emits
  `document.app_permission_revoked`.
- On topic classification routes, moving a document between topics emits
  `document.topic_changed` from `document` and both `topic.item_removed`
  and `topic.item_added` from `topic`. Removing the assignment without choosing another
  topic emits `document.topic_removed` and `topic.item_removed`. Changing
  keywords within the same topic leaves membership unchanged.

A new cycle emits `goal.cycle.started` and `goal.occurrence_linked` in the
admission transaction. For Work, the same transaction emits
`goal.cycle.work_admitted`. For Process, external launch may still fail.
A blocked reservation preserves the request without announcing a start.
The Work and Process reconciliation paths emit `goal.cycle.decided` and
exactly one of `goal.cycle.continued` or `goal.cycle.stopped` per verdict.
Restarting the scheduler does not count as a new cycle.

### Publishing and monitoring rules

Every event API route requires `DREAM_ACCESS` and `AGENT_MANAGE_ALL`.
The server also checks `DREAM_CONFIG_ACCESS` for catalogue reads, simulation
and history, and `DREAM_EDIT` for publishing, suspending, resuming and retrying.
An operator who reads and edits rules in the Events tab needs all four privileges.

The `types` field contains installed events. The `unavailable` field groups
identifiers excluded from execution by reason. They cannot be used in a valid draft.

The `GET /api/dream/events` catalogue lists installed events, their sources
and compatible actions. Publication replaces the local registry with a new
version and signals peers at commit through the realtime relay’s PostgreSQL
connection. Peers reload asynchronously, even while Dream is paused. They
check again on reconnection and every ten seconds in case of missed signals.
To suspend or resume one rule without resending the others, call
`POST /api/dream/events/rules/{key}/suspend` or `/resume` with the `revision`
from the catalogue. A stale revision yields HTTP 409. Requesting the current
state with the correct revision keeps that revision. Suspension freezes
pending deliveries for that rule. Resuming preserves their identity and
priority. Individual history covers deferred actions only.

Publication and both commands return HTTP 200 once every registered live
server has installed the revision. HTTP 202 means the write has already
committed. Read the catalogue again before submitting another command.
`propagation` reports live and pending instance counts. Its state is
`active` once confirmed, `pending` during propagation, `superseded` when
a newer revision has taken over or `unknown` if confirmation failed.
Before activation, let DbAdmin install `dream_event_instances`,
`dream_event_occurrences.resource_hash` and the `project_file_readers` function.
Upgrade all producers. A binary predating this protocol does not participate in the count.
Each registration expires after 30 seconds without renewal. As a precaution,
the server stops using its local registry after 25 seconds. Until it resyncs,
mutations that must confirm events roll back. Pilot handlers using Dream’s
HTTP commit path return HTTP 503. The shared transaction port reports a
storage error to the calling domain.

To evaluate a rule before activation, publish it with `enabled: true` and
`observe_only: true`. The catalogue returns `observations` with a counter for
each rule and action. Counts reflect committed decisions before durable
deduplication. The dispatcher coalesces identical direct calls for the same
rule and recipient within one command. Counters belong to one instance and
reset on publication or restart. Observation invokes no action and creates
no delivery. Effective access events still require their projection reads.

`GET /api/dream/events/deliveries` returns a page and a `queue` summary for each
priority. `ready` counts due actions even while Dream is waiting for a slot.
`oldest_ready_seconds` measures their longest wait. `scheduled`, `suspended`,
`running` and `errors` distinguish future work, suspensions, claims and failures.
Disabling a rule, switching to observation or removing a source or action freezes
the affected pending deliveries. Re-enabling a compatible rule preserves their
original priority. Observed decisions are never replayed.

<a id="event-operations"></a>

### Event recovery and retention

The [administration guide](../../admin/README.md) explains publication. The local
`direct` sample covers up to 1,024 recent calls in microseconds. Each queue priority
reports retained volume, deliveries with more than one attempt and successes in the
last five minutes. Watch the age of `low` when idle slots are scarce. Priorities
never increase automatically.

**Queue age alert.** In your site monitoring system, set a threshold in seconds
for each priority based on its acceptable delay. Poll
`GET /api/dream/events/deliveries?page_size=10` with monitoring read privileges.
For each level in `queue`, raise an alert when `ready` is positive and
`oldest_ready_seconds` reaches the threshold. Clear it when the age falls
below the threshold or becomes `null`. Zero seconds means an item just became
ready. Treat read failures as monitoring outages. Track `errors` and `suspended`
separately. Galaris sends no external alert by default.

**Monitoring across servers.** The most recently started server publishes Dream
status. Other servers check every two seconds. After a reported shutdown or
ten seconds without a heartbeat, one server takes over and recomputes requested
counts. A previous scan cannot overwrite them. The overview rejects observations
older than fifteen seconds. If HTTP 503 persists, check server health and database
access before retrying. Monitoring takeover does not replay actions.

**Finding a delivery.** In Dream, open a receipt and select **View receipt
deliveries**. The same detail is available from a rule, an occurrence or a
branch in the statistics report. It shows the original priority, revision,
filters and actions even after another publication. It marks legacy entries
whose original configuration is unavailable. Closing the detail returns you
to the previous view. In Events, **Failed deliveries** also finds older errors.
Retrying requires edit privileges and affects only the confirmed action.
Dream rechecks current permissions and the active rule.

With registry read privileges, use `GET /api/dream/events/trace` with
`receipt_id`, `occurrence_id` or both `rule_key` and `event_type`. For an exact
statistics row, also supply `source`, `action` and `level` together. Use
`errors_only=true` alone or with a selection. Page sizes follow the history
options from 10 to 500. The response excludes content and recipient IDs.
Only a rule's explicit connection filter can identify an account number.

**Delivery statistics.** With registry read privileges, open the report in
Dream or call `GET /api/dream/events/diagnostics?page=1&page_size=50`.
This on-demand calculation scans retained receipts. The statistics query has
a ten-second timeout. Keep using `deliveries` for routine alerts. Statistics
contain no subjects, recipients or accounts.

- `queue` aggregates each priority. The paginated items group the same priority,
  rule, action, event type and source across revisions. Each read recalculates
  the totals and page using a single reference time.
- `p50_ms` and `p95_ms` are discrete percentiles of the time from creation to
  completion for successful or skipped deliveries over the last 24 hours.
  They include waits, suspensions and retries. With no completions both are
  `null`. `finished_24h` includes skipped and combined requests.
  `completed_5m` counts successes in the last five minutes.
- `retried` counts retained deliveries with more than one attempt.
  `lease_expirations` sums expirations recorded since the upgrade, including
  those followed by success. The last reason is independent. Historical
  attempt counts cannot establish earlier expirations.
- `duplicates_local` counts discarded deferred occurrences on this server since
  startup. It updates after commit. A duplicate creates no branch. A combined
  refresh retains its own receipt and contributes to `coalesced_24h`.
- `storage_bytes` reports physical sizes for the four event tables including
  indexes. Pruning frees reusable space in PostgreSQL. Files on disk might
  keep their current size.

**Stopping and rolling back.** Suspend the rule, wait for propagation and inspect
current leases. Let started actions finish. The scheduler recovers expired leases
after a crash. Keep the rule and receipts for diagnosis. Deliveries stay frozen until
a compatible version allows them. Before returning future commands to the previous
mechanism, verify that it has sole ownership of the effect. Do not send it earlier
occurrences. External effects remain with their owners. For an uncertain Mail send,
compare the account journal with provider evidence before retrying. A Dream refresh
cannot establish that a message was sent.

**Restore.** Stop producers and the scheduler before an offline restore of the database
and matching files. Keep occurrences, deliveries and all ruleset revisions together.
Check DbAdmin convergence and recipient rights. Rebuild read projections from their
source domains without admitting events again. Restart with the affected rules
suspended, inspect the backlog and resume one branch at a time. Successful actions in
the backup remain complete. Reconcile effects that occurred after the backup separately.

**Retention.** Pruning is manual. After backing up and choosing a positive retention
period, an operator can run `back/app/dream/events/prune.sql` in psql with
`ON_ERROR_STOP=1` and the `retention_days` variable. Each call removes up to
500 successful or skipped deliveries. A pending, failed or recent sibling protects
the whole occurrence. Repeat in small batches until the count is zero, then check
volumes. Locked rows may require another pass. Occurrence keys and ruleset revisions
remain in the database to prevent readmission. Their size will continue to grow.
Removing receipts does not guarantee immediate PostgreSQL file shrinkage.

## Autonomous processing

```text
runtime supervisor
       │
       ▼
app.dream scheduler ──► guards Voice + Work activity
       │                         │ activity
       │                         └──────────► waiting / preemption
       ▼
ordered mechanisms, one at a time
       │
       ├─► Topic classification of messages, Voice turns, WorkItems, and Voice sessions
       ├─► Memory extraction from WorkItems, text rounds, and Voice turns
       ├─► learning based on observable Work outcomes
       ├─► deterministic projection of Processes
       ├─► deterministic Memory-driven detection and maintenance
       ├─► triggering of Memory link reconciliation
       └─► no destructive inactivity-based forgetting
```

## Cycle

`resource.index_current_content` extracts and indexes current content from the file
catalogue, Documents, native storage and completed business work items. Admitted email
uses the same mechanism through the mailbox's private URIs. Matching analyses are
reused before further content reads or embedding calls. Lexical search is available
as soon as the source is published. A separate Dream step computes or refreshes
vectors from the stored passages. The receipt records the source identity and
fingerprint. Dream can replay it when current content is restored.

`memory.file_thumbnails` prepares previews of SHA-256-identified catalogue files and
active document attachments: images, videos, PDF, Office, HTML, text and self-contained
3D models (GLB, glTF, OBJ, STL, PLY). It calls no LLM. Bounded renders are atomically
saved in thumbnail storage. Each receipt covers a source version; failures follow
Dream leases and retries. The graph and documents read the same derivative after
checking the source. Formats without a renderer retain downloads and fallback icons.

A wake-up calls the mechanisms in registration order. Each claims at most one
subject. A mechanism without a subject makes no LLM call. New priority activity stops
the sequence. The start of a Voice conversation also cancels the current child work item.

Dream does not infer inactivity from an approximate timeout: it reads the presence of active calls in
`app.voice` and the existence of runnable or leased agentic work through the public
`app.work` surface. The worker is non-critical for readiness.

## Receipt and resumption

`dream_receipts` is the durable source of coverage. A receipt's identity is
`(mechanism_key, subject_kind, subject_id)`:

- no row: subject never examined by this mechanism;
- `running`: lease in progress, recoverable after expiration;
- `retry`: deferred retry;
- `success`, `result_count=0`: subject examined without a result;
- `success`, `result_count>0`: effects applied;
- `error`: retry budget exhausted.

Mechanism identifiers are stable and contain no version. A code change
does not implicitly rescan subjects already processed. When reprocessing is necessary, it
must be triggered by a new subject identity or an explicit business operation.

The prepared output is retained as JSON before it is applied. Effects use idempotency keys
derived from the receipt and their position. An interruption between two writes therefore
does not request a new decision from the model.

## Classification and extraction

The mechanisms `topic.classify_message`, `topic.classify_work`, and
`topic.classify_voice_session` assign activities to a global topic folder. The
messages cover both text and voice conversations. Their
creation policy is checkpointed before application and respects
`DREAM_TOPIC_CREATION_MODE`.

`topic.classify_document` and `topic.classify_dataset` also classify Text and Data documents
without a topic. `app.document` owns their common nullable `topic_id` foreign key;
the Text and Data facades expose each type's sources. Receipts identify the resource version; an
edit, deletion or assignment during inference prevents applying a late decision. Content
and its revisions remain unchanged. Resources reuse existing topics; creation is applied
only in `auto` mode because resources have no conversation in which to request approval
in `propose` mode. An unassigned receipt is not rescanned until the resource changes.
Topic details list documents and datasets readable by the current account without
extending permissions. Merging transfers associations; deleting a topic detaches them.

The mechanisms `memory.extract_work` and `memory.extract_conversation_round` wait for a Topic and,
for text and voice conversational sources, the
exact contact. They use a single structured decision `CREATE`, `LINK`, or `IGNORE`, without a tool or
MCP. Each acquisition retains the receipt and the mechanism's stable key.
Rounds also reuse persisted transcripts and successful document analyses from directly linked
Work items, scoped to the agent and the exact attachment URI. This starts no additional acquisition.
Written messages, transcripts, extracted text and interpretations remain distinct, with coverage,
locators and an attested or unknown version. Late evidence opens a new idempotent receipt.
Application revalidates the checkpoint; reads and recall exclude new derived facts when none of
their supporting evidence remains available. See [0169](../../../../_bmad-output/decisions/0169-conversation-memory-acquired-evidence.md).

The [self-learning Goal](../../../../_bmad-output/decisions/0302-weekly-agent-retrospective.md)
owns procedural learning. Historical Dream learning receipts remain available.

## Deterministic effects

`memory.project_process` projects eligible Process definitions and results. After each successful Dream operation, the
scheduler registers a targeted reconciliation in `app.memory.automation` for each affected Memory
node. Maintenance of `topic_contains`, `contact_contains`, `cycle_of`, `result_of`, and
topic suggestions is therefore no longer a Dream mechanism: it has neither a receipt, nor a
Dream gauge, nor a model call. `MEMORY_LINK_RECONCILIATION_TRIGGER_MODE` allows this
targeted hook to be retained or disabled. A global sweep can also be registered according to the
`MEMORY_LINK_RECONCILIATION_INTERVAL_HOURS` interval; it always waits until work items and Voice are inactive.
The Dream preferences page displays the next due time and allows an immediate manual launch,
executed within the HTTP request without waiting for inactivity.

Duplicate, contradiction, and aging policies belong to `app.memory`.
The Dream mechanism `memory.maintain_findings` executes them sequentially during inactivity:
Memory drives, Dream executes. It makes no generative LLM calls and reads only the
embeddings already calculated when a semantic comparison is necessary. Its receipts ensure
resumption and prevent reprocessing the same revision with the same policy; this high-volume
mechanical work is intentionally excluded from Dream gauges. Aging marks a memory as old without
deleting it from RAG.

## Operational monitoring

For a Samba or Nextcloud connection in recursive mode, an explicit indexing
request creates a `queued` traversal or returns the active one for the same
root and binding. Discovery counters account for `DREAM_FILE_RESCAN_SCHEDULE`.
The Rust executor processes registered traversals without scheduling automatic
root scans.

When idle, Dream reserves one `memory.file_catalogue` page with a `file_directory`
receipt. The first committed reservation emits `file.index.started`. File Share
reads the remote directory outside a transaction. Each page applies up to
500 entries. The cursor holds a listing digest and the next offset. A changed
listing invalidates that offset. A traversal retains at most 4,096 pending
directories, including the current cursor.

Before applying the response, the server verifies the lease, traversal and
binding. Catalogue updates, Memory links, progress, receipt and events commit
together. Only a full traversal emits `file.index.completed`. Entry, depth or
pending directory limits yield a partial result. Exhausting the attempt budget
emits `file.index.failed`. A confirmed cancellation emits `file.index.cancelled`
once. A stale response after cancellation or a connection change has no effect
on the catalogue. A missing child in a listing never establishes deletion.

`file_fingerprint` subjects read complete encountered file bytes and compute SHA-256 without
an LLM, including known-URI mode and Messenger attachments. The 32 MiB analysis limit does
not apply to hashing: temporary materialization uses the declared size, or 64 GiB when
unknown, with the 120-second transfer deadline. Errors use the usual Dream retry budget
and publish no identity. Version metadata is checked before and after reading and before
applying the result. SQL uniqueness on `(owner_agent_id, file_sha256)` and a transaction
lock per hash serialize location binding to a shared entry. Notes and relationships survive;
old entries and revisions remain retained for history. Summaries are acquired per agent
and hash, then shared by current copies. A source change detaches only that location;
revocation invalidates application.

The read-only routes `/api/dream/overview` and `/api/dream/receipts` expose the scheduler state,
coverage, and paginated receipt history. The HTTP contract, filters, and
Dream page expose no mechanism version. Receipt details show its prepared output, its
cost, its attempts, and its latest error. These routes require `DREAM_ACCESS` and global
agent management. Dream settings separately use `DREAM_CONFIG_ACCESS` or `DREAM_EDIT`;
file indexing uses `FILE_INDEX_ACCESS` or `FILE_INDEX_RUN`.

The page loads these projections when opened, then listens for `dream.update`
events from the authenticated websocket. Runtime transitions and terminal receipt changes
trigger a grouped refresh. Reconnection resynchronizes the complete projection.
This reading adds no worker and never wakes a Dream mechanism.

## Extension

A future mechanism implements `DreamMechanism`, provides a stable key, registers in the
ordered registry, and uses the same generic receipt. Subjects may be memories,
groups of memories, agents, or other durable objects. No new root worker should
be added.
