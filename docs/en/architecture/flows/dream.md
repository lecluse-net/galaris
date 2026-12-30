<p align="right"><a href="../../../fr/architecture/flows/dream.md">Français</a> · <strong>English</strong></p>

# Dream Flow

`app.dream` runs work that can wait for a period of inactivity. It does not create
agentic work items and never goes through a driver.

## Local signals

Each module declares its signals in code using constants named `module.event_name`.
It chooses the payload and compatible handlers. After committing a definition,
Process emits `process.definition_changed`. Dream can wake locally when cross-process
notifications are offline. Its scheduler remains responsible for pending work.

All handlers subscribed at emission time receive the context immediately.
Startup code registers handlers again. Past signals are never replayed.
Each domain owns any persistent configuration. The former rules and pending
deliveries no longer run.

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
binding. Catalogue updates, Memory links, progress and receipt commit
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
