# 0332 — Modular Rust backend

Status: Accepted

Galaris is moving its backend to Rust incrementally, starting with agent execution and
inference. Rust code follows the existing `core/app/bridge` layers and the same domain
ownership as the Python backend. A module moves in slices and retains its public contract
with its consumers throughout the transition.

The final server image runs without Python, SQLAlchemy or Pydantic AI. The plugin
system moves to a versioned Rust contract in `app/plugin`. Existing plugin archives
may be incompatible with that contract. Installed data is retained and incompatible
archives receive an explicit verdict.

The Cargo workspace lives at `back/`, with its manifest alongside `pyproject.toml`.
Each migrated domain has a library in its existing `app/<domain>` directory. Cargo
manifests declare the Rust entry points explicitly so Rust and Python sources can
share the directory. Shared infrastructure lives in `core` and remains independent
of business domains. Ported external adapters belong in their existing `bridge` modules.
`back/main.rs` composes the Rust executable alongside `back/main.py`. The latter
continues to load the application activation list in `back/modules.py` during coexistence.

Development and production images build the same `galaris-runtime` binary with the
locked workspace dependencies. Python calls its versioned process interface. Task and
conversation leases, authorizations, effects and inference accounting continue through
their owning Python services until those responsibilities migrate. The experimental
paths initially ran only in development. Protocol 86 enables explicit selection of
the Rust Harness with the matching packaged binary in other environments. Older
binaries remain usable during development hot reload and do not enable this choice
outside development. Packaging a binary never changes the driver identity of an
admitted run.

The embedded Claude Task uses a separate Rust transport for the packaged Claude Code CLI.
It retains the execution-scoped environment, the process slot across exec, and the Linux
parent-death guarantee. Rust drives the guarded handshake, bounded JSON frames, callback
correlation and interrupt control. The host still executes the existing tool callbacks and
MCP server session, with the same Task journal and Galaris authorization boundary. The
Python SDK turn client remains on `@deep`. The image qualification's Task mode verifies
cancellation, approval and worker-loss recovery against the same effect.

The interface keeps the commands and frames used by the existing callers. The Python
resolver prefers the packaged executable and understands historical development images
during hot reload. The Harnais Rust selection keeps the existing persisted identifier
`rust_task_pilot` so enrolled agents and signed checkpoints retain their identity.

For Responses calls owned by Rust, `app/llm` handles SSE framing, tool argument
completion and inference message decoding. The Python gateway writes the native
messages and retains the provider stream for replay. Protocol 4 consumes those
recorded bytes through the same SSE decoder as the live transport.

For admitted Dispatcher and Planner requests, protocol 5 also renders requests
and replays correction history in Rust. The native Chat Completions and
Responses decoders share the same journal boundary. Python applies provider
policies, governs authorization and fallback eligibility, and validates the
registered output contracts before writing a durable result.

Protocol 6 shares provider turn framing in `app/harness` and uses the
`app/llm` decoders for both live and recorded SSE. Task read loops and Chat
Task inspection use the same tool identities and receipt lifecycle for
Responses and Chat Completions. A reply-only conversation can recover an
exact completed inference from its encrypted checkpoint and the existing
inference journal.

Protocol 7 also runs ordinary text conversations through the Rust Harness when
all mounted tools are native. The Harness owns provider turns, streamed
progress, call identities and receipt submission. The conversation checkpoint
binds this loop to recorded model turns and approved operations. The existing
MCP server owns argument validation, authorization and service effects, and
checks the conversation lease immediately before writes. An uncertain write is
never replayed.

Protocol 8 shares the native tool loop with standard text Tasks. Its Task
command acknowledges a suspension tied to the outstanding provider call
before the scheduler applies the existing approval transition. The Task
adapter stores an encrypted checkpoint in the existing journal and relies
on the Task port and MCP authorization transaction to fence each dispatch.
On resumption, acknowledged writes and verified resource creations supply
receipts for the same call. An operation with unknown effects remains blocked.

Protocol 9 adds independent Rust libraries in `core/dbadmin`, `core/authorize`, and
`core/user`. DbAdmin compares normalized schema snapshots before any Atlas operation.
Authorize checks administrator preservation using the active assignments collected
under the existing transaction lock. User computes the next failed-login count and
lockout delay while the authentication transaction holds the existing user lock.
These commands run in packaged development, test and production environments.
The host retains PostgreSQL transactions, and a missing runtime or invalid response
blocks the operation. The old runtime paths continue to serve their own compatible commands.

Protocol 10 shares the native tool loop with Deep submissions. The conversation
domain retains the queue, leases, authorizations and final Messenger delivery.
The Rust engine stops on the original tool call and replays its bound receipts
after a new claim. Its inference admission rule is shared by the Chat, Deep
and Task tool loops. It reuses recorded provider streams and opens an
unsubmitted final slot only under a new lease.

The container entrypoint is `galaris-runtime serve`. It waits for DbAdmin
convergence before starting Uvicorn, forwards interrupts, and preserves stage
failures in the container output and exit status. Development uses the same
startup sequence with the existing debug and reload options. The Python
supervisor still reports the state of application workers.

A separate, loopback-only native HTTP qualification image runs Axum and SQLx
without Python. It serves only migrated endpoints and reports the components
it actually owns. It is not the production server image. The production and
development stacks use the same Rust healthcheck command against their
existing readiness endpoint without changing worker supervision.

The native PostgreSQL layer in `core/database` uses SQLx. DbAdmin uses a
read-only connection to check whether required columns still contain nulls
before contraction. The existing DbAdmin transaction owner retains the
global advisory lock while it waits for the result. The schema target is
still derived from the active SQLAlchemy metadata during coexistence.

Rust also opens and commits the transaction that creates missing DbAdmin
journal tables and their indexes. Python renders their DDL from the same
models used by Atlas. Existing journal relations are retained during replay.

Protocol 11 adds browser refresh rotation in the User library. The Rust process
hashes the presented token, derives the compatible replacement credential and
decides expiry, grace-period reuse and family replay revocation. The host supplies
database observations under the account and session locks it shares with logout,
password changes, deactivation and MFA. It applies the outcome and commits only
after a successful native exit. The JWT and cookie contracts stay compatible.
DbAdmin also runs its public catalog check with SQLx before applying and after
verifying DDL. It rejects objects that the declarative schema cannot describe.

Protocol 12 moves TOTP verification and recovery-code hashing and matching to
the User library. The adapter retains the persisted secret format and consumes
the accepted counter or recovery code under the existing account lock.
Authorize also builds the initial and default role assignment plans in Rust.
The host verifies the plan shape and applies it in the transaction holding the
role or account locks, with the existing HTTP guards and audit behavior.

Protocol 13 moves skill loading and tool visibility into the Rust harness
shared by Chat, Deep and Tasks. The Skill domain still resolves and reads
authorized packages. The encrypted checkpoints bind that catalogue to the
admitted run. Rust reconstructs loaded guides and scoped reader definitions
from the admitted catalogue and tool receipts, while the adapter checks
current authorization and saved content before reuse.

Protocol 14 moves DbAdmin run-journal writes and status reads to SQLx. A single
transaction commits the run and its bounded issues. Status reads the latest
started run in a read-only connection and preserves the existing operator output,
including historical summaries. A journal failure reports its stage and leaves
the original synchronization verdict intact.

The DbAdmin schema snapshot reads visible columns, nullability, defaults,
ordered enum labels, and constraint evidence through SQLx in one PostgreSQL
statement. Foreign-key evidence retains column order and constraint options.
The same statement reads index definitions, including ordering, expressions, and
operator classes. Each constraint-backed index is represented by its constraint.

Protocol 15 admits explicitly read-only external MCP tools into the Rust
loop for Chat, Deep and standard text Tasks. Rust tags the tool's origin
through dispatch and receipt. The Services proxy binds the admitted tool
schema and connection configuration using an opaque fingerprint. It
continues to own live access, human approval and remote MCP transport.
A recovery read verifies the saved content through the same active
connection under the current lease and permissions.

Protocol 16 moves browser session retention to the User library. The scheduled
Python entry point delegates to a SQLx transaction. Rust counts or deletes
the oldest sessions whose expiry is more than seven days old, skipping rows
locked by concurrent operations. Preview mode only counts the selected rows.
User and DbAdmin share the native PostgreSQL connection configuration.

Protocol 17 moves the HTTP requests and streamed response bytes for
authorized external MCP reads into the reusable core Rust transport. The
Services adapter selects it after binding the tool to a live connection.
The MCP SDK owns JSON-RPC, sessions and redirect policy. Requests are
restricted to the admitted origin and response streams close with the
owning client. OAuth and custom network environments keep their existing HTTP
transport.

Protocol 18 moves Atlas target materialization to the DbAdmin library. Rust
prepares the extensions, creates a generated comparison schema and loads the
SQLAlchemy DDL in one SQLx transaction. The Python adapter invokes Atlas
after a successful commit and still removes the schema after comparison.

Protocol 19 includes column types in the SQLx catalog statement. Rust reads the
live schema evidence without SQLAlchemy reflection. The catalog retains the type
notation used by transition predicates, including typmods, arrays and collations.
The authoritative target is still rendered from the active SQLAlchemy models.

Protocol 20 moves Atlas process execution into the DbAdmin library. Rust
launches the packaged CLI for plans and applications, captures both output
streams and terminates Atlas on a timeout or when its parent exits. The host
checks the plan scope before application and redacts diagnostics before logging.

Protocol 21 moves discovery, catalog session negotiation and paginated
`tools/list` for compatible Streamable HTTP connections to `app/services`
in development. The catalogue uses the shared SSE decoder in `core`.
Services applies permissions and model visibility before mounting discovered
tools. The SDK still manages invocation and discovery for connectors that
require OAuth, a legacy SSE endpoint or custom network settings.

Protocol 22 moves authorized modern Streamable HTTP read invocations to the
Services library. Rust sends `tools/call`, relays matching progress notifications,
and correlates responses in JSON or SSE. Services rechecks the admitted connection
before dispatch, preserves result validation and persists the outcome. SDK fallback
is available before the invocation for earlier protocol versions and unsupported
connections. An invocation already sent yields one outcome.

Protocol 23 moves the plugin archive trust boundary to `app/plugin` in Rust.
It reads bounded ZIP members in memory, verifies the publisher signature and
declared content digests, and returns verified bytes to the application validators.
The same module verifies the remote catalogue's signature before its index is
used for installation or revocation.

Protocol 24 moves plugin registry writes to SQLx. Rust retains the shared
PostgreSQL advisory lock while the host prepares contributions. It commits
the release state and its audit events together. The host publishes the
prepared generation after commit confirmation. Development sample selection,
startup recovery, and periodic reconciliation use the same lock.

Protocol 25 moves the remaining registry queries to SQLx. Inventory ranks
active and installed releases by numeric version. Detail reads releases and
audit history in one PostgreSQL snapshot. Workers receive selected releases
and disabled development samples under the registry lock. Template reads
confirm current selection again when retrieving the bounded archive. During
coexistence, SQLAlchemy remains the declarative schema source.

Protocol 26 adds manifest version 3 and the first native executable plugin
contract. The preview adapter passes authorized attachment bytes to a Rust
WebAssembly interpreter without host imports. The module returns bounded UTF-8
text. Signature and executable publisher checks remain prerequisites for
activation. Activation checks the guest ABI before publication. The versioned
interface keeps plugin code separate from Python, host pointers, and file APIs.

Protocol 27 adds manifest version 3 provider declarations. A signed JSON file
defines the Chat Completions endpoint and authentication mode. Rust validates
the profile on activation. The gateway uses Rust HTTP for Chat Completions
with an active native profile, including outside development, and Rust
decoding for raw streams. User credentials remain on the configured provider
connection and calls retain the existing journal and accounting.

Protocol 28 mounts a signed version 3 file catalogue through `app/file_share`.
Rust owns relative path validation, directory listing, authenticated HTTP
metadata and bounded streaming. The existing File Sharing facade resolves
the Service and Connection for each agent and stages authorized bytes for
consumers that require a local file. Withdrawal removes the protocol from
selection while preserving configured Services and Connections.

Protocol 29 moves the editable Drawing format's PNG validation, initial
canvas, and visible-pixel revision comparison to `app/document` in Rust.
A signed version 3 document format selects that codec and supplies its own
qualified browser module. The Documents facade keeps authority for revisions
and access. Its temporary process interface transmits bounded binary inputs
directly after a JSON header so two full-sized revisions fit the codec call.

Protocol 30 lets signed document plugins provide a bounded WebAssembly codec
for source validation and UTF-8 text extraction. The archive binds the module,
starter source, and browser editor to the same signed contribution. Preview and
document modules share a Rust interpreter with no host imports and the same
memory and fuel limits. Document writes use the extracted text for search
within the existing revision transaction.

Protocol 31 moves the remote catalogue transport and watermark to `app/plugin`.
Rust bounds HTTPS downloads, verifies the signed index and ZIP digest, and advances
the durable watermark under the existing file lock. The existing volume and signed
envelope identify accepted indices across upgrades. The host validates full release
manifests before acceptance and rechecks eligibility after downloading an archive.

Protocol 32 gives `app/plugin` one Rust manifest validator for ZIP inspection
and signed catalogue indexes. It checks localized metadata, host-version ranges,
contribution contracts and their declared files. Rust can fetch and accept a
catalogue snapshot in one call. It rejects an invalid or expired candidate before
replacing the cached index. The publication command checks its signed index with
the same validator before staging the files.

Protocol 33 retires Python executable plugin contributions. Install and activate
require native executable contracts. Reconciliation deselects previously selected
Python releases and records one deactivation event under the registry lock.
The installed archive and retained identities stay available in the registry.
Service presets and data templates keep their declarative contracts. Documents,
revisions, saved Services and Connections retain their data.

Protocol 34 ports catalogue publication to Rust. The publication runtime verifies
archives and attestations, reads the signing key, carries forward the signed index
and stages the next directory. It only makes the result visible after validation,
and the final rename refuses any existing destination. The command adapter calls
the current Service and data template validators on the same members authenticated
by Rust.

Protocol 35 moves Service catalogue YAML decoding, index entry validation and
portability rules into the Services Rust module. The plugin verifier also uses
that decoder to bind each preset to its signed contribution and add its provenance.
Data templates are validated as JSON in Rust. The Python bridge receives decoded
Service definitions for the standard `ServiceCreate` schema.

Protocol 36 moves the autonomous inference attempt's physical-call journal
batch transaction into `app/llm` with SQLx. Rust fences the current attempt,
locks the call, assigns both cursors, and copies authoritative accounting
into the physical terminal event. It acknowledges a batch only after commit.
The host reuses one lazily opened writer per attempt and wakes local readers
after acknowledgement. An unacknowledged write is not replayed. The readers,
attempt transitions, physical call accounting, and standalone writers keep
their existing transactions during this slice.

Protocol 37 moves committed attempt cursors to read-only SQLx connections.
Message subscriptions, live provider-wire responses and retained wire replay
read the selected attempt's status and bounded page from one PostgreSQL
snapshot. The host gives up its reader lane before delivering data or waiting
for an event, and discards a lane when a read is cancelled mid-response.
HTTP authorization, local wakeups and the public SSE envelope remain with
the current host.

Protocol 38 moves autonomous inference claims, renewal, user commands,
terminal writes and expired-lease recovery into the SQLx lifecycle in
`app/llm`. State changes take the inference lock before its current attempt
and any physical call. Recovery rebuilds committed messages, accounts for
physical calls, and writes the result and pending command acknowledgements in
one transaction. Command identity is checked before revision and a replay
creates a fresh inference without changing the source. Local wakeups follow
the native commit acknowledgement. Admission still freezes the request
through Python, and the scoped stop-by-physical-call path retains its
contextual authorization and transaction.

Protocol 39 puts the initial durable inference write and committed snapshots
in Rust. The host resolves model, budget and authorization policy before it
passes the frozen request to SQLx. A duplicate identity cannot replace its
request, authority, initial attempt or deadline. For old rows with omitted
defaults, the host may verify the normalized representation without writing.
The native queue projects pending work without loading credentials or
provider traces. The current scheduler still resolves Task and conversation
context through their domain surfaces. SQLx renews permits for active calls
and reaps expired permits after their physical call becomes terminal.
Physical admission and release still share the host transaction with
authorization, budget and trace writes.

Protocol 40 transfers the physical provider receipt, progress writes, and
ordinary completion/cancellation to the SQLx call lifecycle. The finalizer
locks the call, protects existing cost evidence, and releases its permit in
the same transaction as the terminal trace. The host supplies normalized
trace fragments and provider-specific accounting candidates. Rust returns
the committed state and the previous revision needed to form progress
deltas. The first transition that also records a failure incident still uses
the host transaction so the sanitized incident is not detached from its
call. Initial physical admission and the local priority queue also remain
with the host.

Protocol 41 adds the Incident Rust library in its existing module directory.
The composition root binds it to the physical-call finalizer. A new
provider failure writes the terminal call, releases the permit, and appends
the sanitized incident in one SQLx transaction. If the journal write fails,
a savepoint preserves the primary call and capacity transition and the
acknowledgement reports the journal failure. The same writer serves
independently committed incidents. It retains existing occurrence keys,
legacy aliases, correlation enrichment and pattern regression tracking.
Classification and redaction remain in the Incident host adapter.
The contextual journal used by other Python-owned transactions is unchanged.

Protocol 42 moves standard physical provider admission to the LLM Rust module.
SQLx locks provider capacity, checks the current logical attempt's lease,
resolves the account from durable provenance, and enforces the account budget
before committing the call, its permit and its initial request event together.
The host retains queue ordering and LISTEN wakeups. It has no database
transaction while waiting for capacity. An interrupted acknowledgment is settled
against the same call identity. Embedded authorization, internal SDK Task
admission and personal subscription policy still use the host transaction.

Protocol 43 adds the Task Rust library under `app/task`. Its admission port
checks the locked Task and attempt, the admitted run and model, and the
checkpoint waits. LLM uses that port inside the provider transaction for
embedded and internal SDK Task calls. The embedded run's physical-request
quota shares the same commit, including after a retry or history archival.
Rust also checks a personal subscription against the locked provider's
acknowledgement and the durable requester provenance. Archived Mail ancestors
can deny use but never confer authority. Python still performs the routing
preflight and authorizes embedded Chat and Deep calls, including live contact
and workspace checks.

Protocol 44 moves the physical admission transaction for embedded Chat,
Voice rounds and Deep to SQLx. Conversation owns the attempt proof and locks
the current rows only after the live access check, so a stopped or altered
attempt cannot use a late positive reply. LLM counts the logical request,
charges the attributed budget, and commits the call, permit and request event.
The host still owns the access adapter for Messenger/bridge contact policy,
Deep membership and workspace validation, and encrypted checkpoint decoding.
Domain receipts written by those policies are separate from physical admission.

Protocol 45 authenticates encrypted Conversation checkpoints in Rust. The
physical admission transaction reads the latest record from the revalidated
attempt and refuses a pending authorization or an invalid token. It no
longer sends the record to the ACL adapter. The Rust reader also restores
single-record and delta-chain checkpoints for recovery, preserving the
existing Fernet format and parent/prefix checks. The host still resolves
the configured key and supplies it to the relevant native stdin frames.
At this stage, checkpoint writes and membership, contact, and workspace
policies remained in the host.

Protocol 46 moves durable Chat, leased Voice round, and Deep checkpoint writes to
Conversation's SQLx port. Rust verifies the current lease and driver under
lock without blocking foreign-key references, seals the snapshot, and
acknowledges only after commit. A Chat delta
can extend only the exact persisted parent and stays within the bounded
chain. If another writer replaced the parent, Rust writes a full snapshot.
When an operator restarts a round, Rust seals the rebased checkpoint and the
host creates the successor in the existing transition transaction. The host
still projects and indexes checkpoint payloads and resolves the encryption
key. Contact, membership, and workspace policies are unchanged.

Protocol 47 moves the Task run-state transaction to SQLx. A single commit
merges the current checkpoint, partial result or delivery receipt with
the Task, projects the complete checkpoint or receipt to the attempt, and
preserves the Task revision, audit metadata and lifecycle observations.
Rust rechecks the objective, attempt lease and known run identity. It reuses
unchanged journal prefixes only at the expected revision. A second delivery
start is rejected while holding the same Task lock. The locks remain
compatible with an uncommitted physical call's foreign-key references.
The host still serializes the driver state and projects committed updates
to the scheduler and WebSocket subscribers.

Protocol 48 binds a logical Task run to its leased attempt and writes the
timeline and watchdog activity through SQLx. Admission merges local context
edits into the current row and verifies the objective under lock. A Task
admission entered from an existing host write transaction still joins
that transaction. A read-only caller passes its staged JSON edits to the
native writer. The attempt retains its timeline for the same run and
starts a new timeline only when the run changes. A worker whose lease or
run has been replaced cannot update either projection. Rust keeps only
the bounded semantic event fields and omits the private driver payload.

Protocol 49 moves the live Task activity projection into Rust. Bounded lanes
assemble text, reasoning, and tool snapshots and redact bounded previews.
Only the display checkpoints are written to PostgreSQL. Their sequence,
terminal marker, run identity, and lease are checked under lock. A restarted
lane reloads the durable projection, and a competing newer checkpoint takes
precedence over volatile fragments. The host still determines subscriber
interest, authorizes distribution, and coalesces pending WebSocket sends.

Protocol 50 moves normal and fast-path Task admission and lease renewal
to SQLx. Rust orders runnable Tasks, reserves the shared agent and owner
slots, and checks causal and Goal budgets before writing the lease and its
attempt together. It counts historical physical LLM usage via the LLM
domain. A budget denial preserves the Task and records its next eligibility
time. The host still resolves Harness capacity and the automatic inference
budget policy.

Protocol 51 moves Task settlement and lease-expiry recovery into SQLx.
Rust closes the attempt and releases the lease in one transaction. It retains
committed successes, computes bounded backoff, and refuses to replay inline
attempts or effects without a verified recovery path. Recovery skips rows
already locked by another worker. The queue keeps an expired lease out of
admission until recovery releases it. The host supplies driver checkpoint policy,
localized messages and typed errors, and notifies dependents after commit.

Protocol 52 uses the same locking and budget checks for inline admission.
The host commits any staged Process linkage before requesting admission.
For a workflow Tool context, Rust commits the Task's phase, lease and
attempt together. The Process worker rechecks its own authority before
dispatch. Process remains the receipt owner. Rust projects a durable
receipt into the Task and closes its attempt atomically. Suspension keeps
unrelated pauses, and a terminal receipt cannot be overwritten by a duplicate.

Protocol 53 moves Task tree pause and resume and the interruption of
competing leases into SQLx. The root's current assignment is checked under
lock. Descendants follow the existing tree authority, not a second access
grant. The write keeps independent holds and records interruption before
signalling the exact local lease. A quick resume cannot renew the
interrupted lease. The host still resolves access scopes and owns contextual
retries involving a driver's recovery journal or a terminal plan in protocol 53.

Protocol 54 executes manual retries in SQLx. Rust checks the authorized
root, expected revision, and absence of an outstanding lease. It locks the
plan membership before computing its cursor, preserves ordinary successes,
and archives the previous report checkpoint when refreshing a closing
action. A delivery-only retry updates its parent and child in one commit
without clearing the delivery receipt. The host resolves driver checkpoint
policy and returns only a decision or changed envelope fields. A failed
policy or storage error leaves the whole retry uncommitted.

Protocol 55 moves the checkpoint policies of the internal Harness,
embedded Claude, Hermes and the managed runtime into the Rust checkpoint
module. Task reads the checkpoint under its row lock only when a recovery
decision needs it. A reconcile verdict preserves the identity of the
operation to observe. It does not authorize another send. Manual retry
keeps or archives evidence according to the driver's contract. The host
port remains for third-party policies and validation of Rust Harness
journals still owned by the host.

Protocol 56 assesses the Rust Harness journals too. Task authenticates
sealed mounted and skills-only journals with the existing Fernet key and
checks the run, Task, request bounds and tool identities under the Task
lock. Plaintext read-only journals remain readable. Deep authenticates the
stored envelope and binds it to both the session and submission. For the
Rust Harness, its recovery check returns only a status and verdict. The
execution host still restores typed receipts for replay and rechecks
live authorization before a tool can act.

Protocol 57 moves the replay cursor for Task, Chat and Deep into the shared
Rust tool loop. It receives the durable slot and operation identities without
the receipt bodies. Rust checks the complete batch before dispatch: a closed
slot must match exactly, and only the recorded tail can finish recording a
partially settled batch. The loop derives the lease, tail and receipt facts
for inference rebinding from the saved prefix. A SQLx cursor reads the
provider state without the inference body. The host persists receipts and
rechecks authorization at the domain boundary.

Protocol 58 seals mounted-tool and skills-only Task journals in the
native Task writer. The private journal travels outside the checkpoint
patch and is never written to JSONB in plaintext. Rust checks the Task,
lease and run binding and commits the same encrypted envelope to the
current Task and its attempt archive. A failed archive write rolls both
back. The Rust reader can restore the historical read-only and Fernet
journals. The host still materializes receipts for live access checks.

Protocol 59 owns settlement of mounted Task tools in the Rust loop. The
Services read-only SQLx port distinguishes absent, claimed, acknowledged
and conflicting dispatches, and reads approvals in the owning Task scope.
A claimed dispatch goes through reconciliation even when approval remains
available. A pending approval suspends the loop. Failed writes without an
explicit rejection cannot yield a tool receipt. The mechanism grants no
authority: domain adapters apply their live permissions and atomic
dispatch claims before any effect.

Protocol 60 shares this settlement engine with Chat and Deep while
preserving their stricter recovery rule. A conversation may verify a
settled read but cannot redispatch a started write whose receipt was
lost. The native SQLx reader binds an approval to its exact round or
Deep submission. The host still identifies invented transcript turns;
the Rust loop uses that evidence to refuse their tool calls. The loop
acknowledges approval suspension even in Chat without external reads.

Protocol 61 projects both live and final conversational replies in Rust.
The Chat Completions and Responses codecs emit structured fragments to
one filter while retaining the original provider result in the inference
journal. Echoed contexts may cross chunks and quoted fenced transcripts
remain visible. The tool loop derives the invented-turn verdict from the
assembled provider text, independent of the bounded live probe, and
discards such assistant text from the next tool turn in both protocols.
The reply-only and bounded Task-read paths use the same filter.

Protocol 62 owns round and embedded Deep model admission and tool debits
in the Conversation SQLx module. Round attempts inherit the first
request limit and the latest tool allowance and spend. Deep keeps its
binding and allowance across lease rotation. A reservation is committed
only for the current live claim and does not reset a higher recorded
spend. Deep still relies on the host's room, runtime and checkout access
facades. The native writer locks the submission then the session and
requires a fresh access verdict before committing.

Protocol 63 moves the Conversation and Deep queues, lease renewals, and
interruption recovery to SQLx. The text Round claim and its attempt share
a commit. Heartbeats verify the deadline after obtaining the row lock.
The Deep acknowledgement carries the room and exact lease. A delayed
worker cannot acquire a replacement lease by reading the current owner.
Recovery preserves newer input, explicit controls, exact Messenger
receipts, and the distinction between an interrupted attempt and a failed
one. Deep never issues another reply solely because the original worker
lost its lease. The host still reads contact authorization and checkpoint
policy and publishes wakeups after commit.

Protocol 64 authenticates and assesses checkpoints in the locked SQLx
scheduler transaction. Chat validates the checkpoint owner and allows
reconciliation only for an authorization wait. A response-only command
requires a safe checkpoint. Deep applies the native Rust and embedded
Claude driver policies. The Rust Deep journal must match its exact session
and submission. The host supplies the registered scoped driver catalogue
and still owns contact checks, third-party policy, and post-commit wakeups.

Protocol 65 moves the canonical Messenger contact proof into the
Messenger crate and shares stored human and peer dialogue policy with
Agent. Conversation supplies the exact linked input identities. Its
scheduler validates claimed rounds subject to consent, and physical LLM
admission repeats the native contact check after locking the attempt.
Composition supplies only enabled bridge capabilities. Mail proofs and
the composed Service resolver for inherited global identity parameters
remain delegated. The host still sends consent questions and wakeups.

Protocol 66 moves inherited identity resolution into the Services and
Connection crates. Services resolves the effective declaration and
compares an authenticated encrypted global value locally. Connection
combines that verdict with the exact Service's local account parameters
and requires one distinct agent. Messenger consumes only that identity
decision. A forced global suppresses local matches and a nonempty local
override suppresses ordinary inheritance. Bridge-specific receipts and
declarations owned by a live host registry remain delegated.

Protocol 67 moves the Mail bridge's receipt recording, INBOX identity
check, settled authorization recheck and Task acknowledgement into
SQLx. The acknowledgement uses the canonical Messenger journal and the
exact Task owner. A soft-deleted Task still proves admission and is not
restarted. The host resolves the effective Service policy
and configuration fingerprint, owns initial consent, rereads IMAP on
configuration changes, and handles SMTPUTF8 comparison.

Protocol 68 gives the Connection crate the committed function policy
lookup. Mail verifies its exact account and resolves local, Service-wide,
and software defaults in one SQLx snapshot for settled receipts. Issuing
new consent and resolving the configuration fingerprint remain with the host.

Protocol 69 moves Service authorization settlement, deferred reservation and
its explicitly no-effect release into SQLx. Rust encrypts bounded receipts
with the existing Fernet key. It also owns expiry, unknown-outcome
classification and retention batches without waiting on active row locks
or overwriting a terminal outcome. Initial consent, dispatch authority
revalidation and consumer wakeups remain hosted.

Protocol 70 moves deferred authority claims into the Services transaction.
Agent owns the manager lock and Task verifies the persisted execution scope
and user pause. Connection and Services share the effective function lookup.
The host still projects the composed capability registry, connection
configuration fingerprint and non-Task contexts. A continuation verifies
authority without issuing a new dispatch claim.

Protocol 71 fences the deferred configuration projection with a PostgreSQL
revision witness shared by the host and SQLx. An intervening Service,
account or parameter write requests a bounded reprojection with no
dispatch and no invalidation. The existing signed, effective
configuration decides whether the approval survives the fresh projection.

Protocol 72 owns approval outbox leases in the Services SQLx worker.
Each step claims one due row without waiting for locked rows. Notification
attachment, failure and invalidation, and wake acknowledgements require
the exact unexpired deadline returned by that claim. The host still
renders and delivers Messenger prompts and invokes the domain wake ports.

Protocol 73 decodes the durable gateway's Chat Completions and Responses
traffic in Rust after the unchanged wire bytes are journaled. It projects
both streaming events and non-streaming JSON without calling a second
SDK model. The isolated legacy decoder keeps older development images
usable during the transition. Provider request construction and the
remaining managed harness loops are separate migration work.

Protocol 85 reads durable inference transcripts in SQLx. The cursor is scoped
to the exact attempt and returns its stored JSON, including opaque provider
fields, without rebuilding an SDK object or restarting an inference. Reading
an archive does not confer authority to resume it. Hosts using older images
read the same JSON without the SDK. The native harness also renders skill
guides without changing the saved receipt format. An eligible delegated MCP
Streamable HTTP diagnostic uses the authorized address for both preflight and
native discovery without changing the original TLS or HTTP authority. OAuth and
caller-owned transports with hooks retain their client path.

## DbAdmin catalog ownership

The checked-in PostgreSQL DDL under `back/core/dbadmin/schema/` replaces SQLAlchemy
metadata as the sole schema authority. The native runtime embeds it. SQLx compares
the live catalog with that target using the same PostgreSQL catalog query in an
isolated, rolled-back planning transaction. Atlas receives the same target, with
required columns staged as nullable in its comparison schema when applicable.
The journal bootstraps from its declarations in that same catalog. SQLAlchemy
models remain compatibility mappings for Python code and do not supply DDL.

The native SQLx ENUM preflight checks ownership, ordered labels, dependencies,
and constant defaults before any domain action, also on a dry run. The same
rules are reapplied under locks for the native batch transaction. An interruption
before commit discards the whole batch. Historical label mappings now ship
with the SQL catalog.

Rust holds the existing global advisory lock on one SQLx session through schema
and data convergence. Its parent channel closes on release or host exit. The
orchestrator cancels the active phase if the native holder loses its session,
and does not report success without a release acknowledgement.

This changes the procedure in ADR 0044, not the boundaries that protect existing
data. The Python orchestrator and registered actions, datasets, and reconcilers
remain until their native replacements preserve their guarantees.

The progression and remaining agent execution slices are tracked in the
[migration plan](../plans/migration-progressive-rust.md).
