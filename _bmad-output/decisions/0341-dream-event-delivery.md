# 0341 — Event delivery and the Dream scheduler

Accepted for the opt-in pilot and the first domain integrations

The domain that owns a command confirms its facts. The final transaction owner
collects the direct calls in memory and inserts each deferred occurrence and
its destinations before commit. Dropping the batch discards the calls. A
failed durable admission fails the transaction. An acknowledged commit releases
direct calls even when the Dream scheduler is paused.

## Domain commands

The installed server binds a single publisher to the Dream registry at startup.
The port lives in `core.events` so account and authorization writers do not
depend on application modules. The typed catalogue binds each signal to a
source. A writer can transfer its final SQLx transaction and a list of confirmed
facts. There is no field for request data, credentials, resource keys or
recipients in that list. Each item gets an independent occurrence identity.
The writer must exclude duplicate commands before handing over the transaction.
Standalone tools and tests without a publisher retain their original commit.

The publisher stages admission on the borrowed connection and returns a
one-shot callback to the common commit function. Only that function can
release direct calls after the transaction owner's finalizer succeeds.
Document uploads retain the storage error and compensation path. Admission
failure drops the anonymous file before any final link can be published.

For these signals, immediate rules can wake the scheduler and deferred rules
can refresh Dream monitoring. Deliveries cannot themselves trigger another
Dream run signal. Producers requiring resource access, account filters or stable
external deduplication keys continue to use an explicit batch. A borrowed
connection cannot confirm a command independently of the outer transaction.
The [coverage table](../initiative-galaris/couverture-evenements.csv) lists entry points
separately from routing tests. Publication remains an administrator decision.

The parameters API owns scheduler availability settings and Web Push settings.
Under the parameter row lock it compares effective values before emitting
`dream.enabled`, `dream.disabled` or `settings.push_changed`. The latter covers
delay and contact only. The generic setting signal still describes the stored
write. None of these facts carries the setting key or value. A deferred branch
on disable remains queued until the scheduler can claim work again.

A manual memory action emits `dream.manual_requested` when its receipt commits.
The receipt can already record a failure or still be awaiting thumbnail capture.
Only autonomous claims and entry into processing produce `dream.run.claimed`
and `dream.run.started`. A retained receipt link never grants access to the receipt.

Service and connection writers compare the authenticated stored values and
local overrides while holding the existing writer locks. Resubmitting the same
secret, keeping a mask or saving unchanged metadata produces no change signal.
A global enforcement change and a local inheritance change remain observable
even when the effective value happens to be the same.

Calendar confirms submission only after Work or Process has acknowledged the
launch and Calendar has saved the reference. Repeated failures in the same
state produce one signal. A Process definition revision tracks the executable
content and its sources. Metadata, restoration of a previous revision,
archival and transfer of ownership have separate signals.

Chat presentation, archive and mute signals refer to the current membership.
Compare the displayed label including its room fallback. A member can change
their own view without changing other members' views. Direct and deferred
signals never carry labels or room identifiers.

Document writers confirm a single fact for each distinct linked or unlinked
URI under the final carrier lock, including references in legacy manifests.
Data and Process references use their specific types. Other internal references
use the generic reference signals. Consent to a document application has its
own grant and revocation signals. A link does not confer that consent or
access to its target.

For PDF results, only a new derivative or a changed fingerprint creates
`file.index.derivative_ready`. The same transaction confirms the parent
delivery. Before refreshing monitoring, Dream checks the exact derivative,
digest, file and current reader access. A cache hit emits nothing.

## Storage and access

On the agent upload and task attachment routes, deferred admission precedes
publication of staged bytes. Storage retains open descriptors for the new
links through the outer commit. A failed publication, an integrity constraint
rejection, a serialization failure or a deadlock allows removal of these links
after an identity check. Once commit starts, cancellation or loss of the reply
preserves the bytes. This compensation applies only to newly linked files.
Borrowed transactions and writes that can reuse existing objects need their
own final confirmation. No directory scan may infer rollback from a missing row.

A project attachment removal emits `attachment.unlinked`. Both the project
and agent file routes use the storage domain's returned tombstones to identify
`file.deleted`. Physical purge has a separate lifecycle.

File Share confirms `file_index` facts in the catalogue transaction. A known URI
probe must still own its reservation. An incomplete listing, an inaccessible
resource or a changed account cannot establish a deletion. When projection
fails, its savepoint discards all partial changes and facts. Only exhaustion
of the repair budget emits an observation failure. A repeated cancellation
of a terminal traversal has no effect.

For an explicitly queued recursive traversal, Dream reserves one directory
page at a time. The first reservation commits `file.index.started`. File Share
reads the provider outside the transaction and verifies the directory cursor,
the live connection and the active traversal before applying the page. The
page receipt, catalogue updates, Memory links, progress and events commit
together. Only a complete traversal emits `file.index.completed`. Exhaustion
of the attempt budget emits `file.index.failed` once. Partial, cancelled and
excluded traversals cannot produce a completion. A changed listing invalidates
its cursor and uses the same bounded retry policy as a failed read.

Immediate rules can wake Dream in memory. Deferred monitoring requests carry
the agent, connection, binding digest and opaque resource key. Dream checks
the live binding again before notifying the monitor. No path, descriptor or
file content is required for delivery.

Each rule has one explicit level and a list of compatible actions. Several
rules may handle one fact. `immediate` uses only the local registry, authenticated
socket identities and an in-memory wake signal. The dispatch path has no SQL
connection, retry or persistent history. Failures are isolated per action.
A disconnected client or a client on another server can miss this signal.
Files and Project task attachments recheck their authorized API when the view
becomes visible, on reconnection and every minute while visible. A pending
authorization cannot reopen cached bytes across a file invalidation.

`high`, `normal` and `low` share Dream's existing autonomous election, pause
conditions and lease limit. An admission may wake an idle scheduler. Each
worker observes the full delay after an operation and the failure backoff.
This delay is local to each server. A lease identifies a single action. The
recipient, action and priority are fixed at admission. A suspended rule stops
new admissions on updated instances and freezes its pending deliveries. Only
the current unexpired lease may commit a local effect and its successful state.
The pilot supports transactional invalidation and monitoring notices. A
successful receipt confirms the relay request. It cannot certify browser delivery.

Mail owns confirmation of an authorized receipt. The Rust owner command consumes
that receipt under its row lock and admits ordinary human Work through the Work
domain. A nullable foreign key retains this direct link. A prior inbound transport
reservation, an archived Messenger Work or an existing confirmation precludes a
second dispatch. Reads and approvals alone cannot initiate Work. The Rust command
does not enable background IMAP polling or change the historical transport path.

Only the confirmed transition emits `mail.inbound.admitted`. The high-priority
monitoring rule must select one connection. The delivery retains this connection,
the agent, the receipt key and a keyed digest of the admission. A new account on
the same rule key cannot consume a previous account's requests. Mail rechecks the
live account, processing grant, configuration, original Work and digest inside
the leased transaction. The Dream relay contains no sender, body, subject or
account reference. It can neither dispatch another Work nor contact IMAP.

Only a committed scheduler check changes local slot availability. A failed
check or lock contention leaves the previous observation intact. A new
delivery batch signals readiness once after commit. A duplicate admission
signals nothing. A manual retry also signals readiness. An automatic retry
signals its due transition only when the eligible claim commits, keeping
interrupted claims and manual retries distinct. The earliest eligible retry
can shorten idle polling. The scheduler still enforces the post-operation
delay. All three Dream signals are local and can only request a fresh check
through `wake_dream`, preventing recursive queue admissions.

An autonomous Dream receipt can produce several distinct facts. The
reservation transaction confirms `dream.run.claimed` for one lease. Only
entry into the worker operation after that commit produces `dream.run.started`.
Starting includes preparation and does not attest to any external effect.
A crash can leave a claim without a start. Direct and observation-only starts
need no database access. A deferred start locks the current unexpired claim
for admission, then releases it before any provider I/O. Deliveries of rules
are excluded at both stages and from all run results to prevent feedback.
An attempt-scoped fact uses the lease as its operation key. Applied and
terminal facts use the receipt. An optional foreign key on the occurrence
links these deliveries to the same source receipt without changing their
deduplication keys. Removing the source clears this link. Receipt details
remain subject to an independent authorization check.

The monitoring room receives a single `dream.update` payload with
`scope: events` for project share changes. This payload contains no grantee
or resource data. When applying the first attempt of such a refresh, the
leased operation may cover up to 499 more consecutive eligible first requests
for the same project, ruleset revision and priority. Grant, change and revoke
rules each retain their own occurrence, action and recipient. Another effect,
a retry or a different scope ends the contiguous group. Suspended and future
entries stay out of the eligible sequence. No additional lease is claimed.

The relay request and all covered receipts commit together. Each covered
receipt has one attempt and the reason `coalesced`. If a check constraint
rejects a covered receipt, a savepoint isolates the failure and only the
leased action proceeds. An invalid lease or a failed commit discards the
whole effect. Targeted file invalidations, access checks and direct dispatch
stay independent. Keep the cap at 500 total receipts to bound writes and
row locks per operation even after a long pause.

An enabled rule may set `observe_only` to count decisions in its local registry
revision. A transaction that rolls back contributes nothing. Counters contain
no recipient or resource identifiers. Publication creates a new set of counters,
so a late commit cannot contaminate the next revision. Observed decisions have
no durable representation or replay path. Like disabling a rule, observation
freezes earlier pending deliveries for that rule. The scheduler checks the
current event, source, action and execution mode before claim and again before
application. Switching to direct execution leaves the deferred backlog frozen.

[Effective sharing access](0339-effective-sharing-access.md) remains synchronous.
The pilot derives catalogue changes from the union of live access paths,
separately for users and agents. Rebuilding the projection by itself emits no
event. An invalidation carries no resource content and confers no permissions.

For `file.access_gained` and `file.access_lost`, the Project command compares
its own before and after snapshots. The DbAdmin function `project_file_readers`
reads the synchronous projection under ordered file locks inside existing
statements. It publishes nothing and runs only for commands tracking these
changes. This adds projection work to the producer, without another top-level
SQL command. The direct dispatcher receives only in-memory decisions. Neither
the projection triggers nor a database migration can enqueue actions.

The PDF pilot admits `classify_pdf`, `summarize_pdf` and `thumbnail_pdf` only
on a human reader's first effective grant to a managed PDF. The deferred
occurrence pins the SHA-256 digest in `resource_hash`. Each branch uses the
recipient's current default role and a live read grant. File Share verifies
the stored bytes and uses bounded local text extraction and WebP rendering.
Keyword suggestions and extractive summaries change no existing classification.
No PDF content goes to a model or another provider.

Preparation runs outside the publication transaction. Before publication,
Dream rechecks availability, lease and rule eligibility. File Share rechecks
the recipient and digest under lock. A versioned, content-only derivative
and its receipt commit together. The same file can reuse that derivative
across recipients. Removal of one grant never deletes another reader's result.
Reading insights requires the task's current attachment permissions. The
thumbnail cache retains the normal agent download checks. No file content
appears in administration history. Storage owns derivative cleanup.

The initial registry is empty. Publication replaces a version atomically on
one server. Each revision owns an immutable index of enabled rule positions by
event name. Positions preserve declaration order and source wildcards. Both
simulation and dispatch use the same compiler. A late commit checks the live
index again before invoking a direct action. The catalogue of compatible
types and actions is process-local and independent of the installed rules.
Catalogue reads check instance status and reuse the current revision whenever
it is healthy. This cache excludes authorization decisions and does not
replace transactional eligibility checks for durable deliveries.

The publication transaction sends a PostgreSQL notification on a
private channel using the existing realtime listener connection. Its only effect
is a local wakeup. Nothing is forwarded to clients. Peers refresh independently
of Dream's claim loop, on notification, after reconnect and on a ten-second
fallback timer. A missed revision is superseded by the latest committed version.
Every HTTP server, including one without scheduler ownership, registers a
random process UUID in `dream_event_instances`. Registration and publication
take the same short transaction lock. A server acknowledges a complete revision
after installing it in memory. An outstanding direct invocation holds the local
registry read lock until it returns. A late commit checks the current rule
against the actual event source before dispatch. Suspension and resume change
one key in the latest revision under the same optimistic version check as
full publication. Repeating the current state preserves the revision.

The publisher waits outside the write transaction for up to one second of
polling, with a two-second overall limit on confirmation. HTTP 200 requires
all live registrations at the requested revision. HTTP 202 records a committed
write awaiting confirmation or already superseded. Catalogue reads include
the current counts without exposing process identities. A disconnected server
stops accepting event-bearing changes and direct calls after 25 seconds without
a successful renewal. PostgreSQL expires the registration after 30 seconds.
The next renewal removes expired rows. These control operations do not add
SQL to the direct dispatch path. Upgrade every producer before activation.
Unregistered binaries from older releases cannot acknowledge a revision.
Keep activation limited to
the pilot until the [execution plan](../backlog/story-execution-evenements.md) establishes
cross-instance convergence, failure recovery and capacity. No external effect or
existing workflow is moved to this queue by installing the schema.

## Administration and retention

Reading the event registry, simulation, delivery history, diagnostics or
related deliveries requires Dream access, management of all agents and
Dream configuration access. Publication, suspension, resumption and retry
add the edit grant. A writer locks every required grant in the same
transaction as the change. Losing configuration access also removes
the ability to mutate a registry through a previously authorized session.

An operator can follow a retained receipt, an occurrence, a rule and event,
or an exact statistics row. The original source filter, optional connection
filter and action set come from the admitting revision. Neither a missing
historical rule nor a reused key permits substitution of the current rule.
The lookup omits subjects, content, recipients, hashes and lease tokens.

Recovery increments the delivery's expiration count while clearing an
expired running lease. A later successful attempt replaces the last reason
without losing that count. Existing rows start at zero on upgrade. Neither
past expirations nor receipt links can be reconstructed from attempt counts.
Admission counts newly inserted occurrences in the same statement as the
deliveries. A local counter records suppressed duplicates only after commit,
including repeated candidates within a batch. It never counts coalescing
as deduplication and cannot cause an extra scheduler wakeup.

Only an explicit statistics request computes ordered percentiles and physical
table sizes. A single query uses the same eligibility rules as the scheduler
and aggregates both priorities and branches across retained revisions. The
branch key includes event type and source so that reusing a rule name cannot
merge unrelated producers. The read requires registry monitoring privileges
and returns aggregate values without subject or recipient identifiers.

The most recently started observer publishes the shared Dream runtime.
A displaced observer stays on standby and checks every two seconds. It may
replace a stopped publisher immediately or one that has missed ten seconds
of heartbeats. PostgreSQL checks this condition while locking the singleton
row, before the monitoring API's 15-second freshness limit under normal load.
The new publisher preserves outstanding count requests, clears old counts
and uses a fresh identity. A late scan from a previous tenure cannot finish
the new request. Observation has no authority to claim or replay deliveries.

The Dream Events tab renders the server catalogue and its rule graph. The
[unavailable inventory](../../back/app/dream/events/unavailable.json) is informational.
It grants no route, compatible action or execution right. The HTTP probe checks the
disjoint union against the [coverage table](../initiative-galaris/couverture-evenements.csv).
Registration alone enables no rule. Operational and security signals whose failure
must remain independent of Dream stay with their existing owners.

The Goal scheduler confirms a cycle start and its occurrence link together.
Work admission has its own signal. A scheduled Process admission cannot establish
remote execution. The transaction that records the verdict emits the decision
and continuation or stop, including when the Process has already terminated.

An explicit retention window applies only to terminal successful or skipped
deliveries. A failed, open or recent sibling protects the entire occurrence.
Occurrence keys and their ruleset snapshots remain durable. Compaction of those
keys would require a separate deduplication contract. Operators must account for
their growth. No retention period is selected implicitly.

## Frontend dependency review

The Files browser subscribes to `core/websocket` through the public transport
to reuse the authenticated connection and its subscription lifecycle. Resource
authorization stays on the server. Chat, Process and Project already consume
`app/file_share/interface` for the shared pending attachment list and its
types. Recording these three dependencies keeps selection, preview and file
metadata under the same owner across consumers. Each dependency points toward
the public provider. None introduces a private import or expands a cycle.
