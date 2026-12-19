# 0340 — Agent execution control and durable text replay

Accepted

This decision extends [0335](0335-unified-rust-agent-inference.md) for native
executions admitted through [the v1 interface](../initiative-galaris/agent-execution-v1/schema.json).
Historical operations keep their SQL reader, lease recovery and accounting.
No backfill or client protocol change is required.

## Admission and authority

`app.agent.execution` accepts five internal operations. `submit` requires either
an authenticated caller or a profile bound to the transaction in which Work
or Conversation has checked the exact source, lease, agent, model, route and
prompt. A profile carries an immutable fingerprint of the ordered input,
output contract, deadline and limits. A caller cannot select its authority
through a field in the request.

Direct calls select a configured model, with the revision of the internal
harness for `agent_call`. Both use the tool-free Rig path. Unsupported input,
target, capabilities or options are rejected before sending. Profile runs
use the installed dispatch rules for Work steps and Conversation
turns. A model dispatch, a planning step and the execution of a child are
distinct reservations. Work continues to schedule and settle the tree.
Conversation retains ownership of delivery, suppression and Messenger
identities. Clarification interactions created after inference
settlement remain with their current owner.

When checking access to native tools in a direct Chat or internal Deep
session, lock the room before taking shared locks on the round or submission.
This keeps membership stable while the transaction verifies the lease,
sender and grants. A concurrent reader can delay that check. It cannot
invalidate an approved continuation by temporarily hiding the room.

### Driver and owner boundaries

| Owner | Bound input | Authority and settlement |
|---|---|---|
| Work | Work, attempt, run, driver and lease | The scheduler issues the reservation. Explicit retries and child synthesis receive new admissions. An observer reconnecting to a managed actor keeps the original run. |
| Conversation | Round, attempt, ordered messages and optional image URI | Messenger rechecks the sender, consent and original resource. External contact authority grants no human Chat access. A Work objective is a private intermediate result of the originating round. |
| Deep | Session, submission, lease and driver | The public origin remains `conversation`. Deep owns steering, approval, cancellation and publication. A rotated submission lease cannot inherit a reader from the previous lease. |

Claude uses a scoped gateway permit per physical call. A detached gateway
call keeps its existing billing identity. Its first event also binds the
verified parent attempt and file reference for authorized inspection and
retention. A timestamp alone cannot select the billable calls of a new turn.

A managed OpenAI Messages endpoint selects its own model. Only its bound
manual profile can have a null internal model reference. The domain records
the send marker and the execution transition in one transaction. Reattaching,
waiting for children and collecting approvals preserve the remote actor's
identity. The generic worker cannot claim, expire or resubmit this operation.
The owner's result supplies usage where there is no local physical call.

Manual Work, Deep and image drafts stay private on the common observer.
It publishes an accepted final answer after the owner's delivery checks.
The dedicated Deep interface retains its own authorized preview and steering
protocol. Its cursor points into public preview batches or the already
published Messenger reply. A local stop can leave a remote effect uncertain.

Each uninterrupted span of Deep text has one SQL reference. The first
synced batch opens the span. Before the next activity or terminal event,
Conversation seals its last sequence. Intermediate text batches still check
the room, lease, redirect and access in PostgreSQL. They append to the run
journal without inserting a new SQL event or updating a cursor. Each preview
publisher accepts at most 4 MiB, 65,536 text fragments and 64 text spans.
Losing the optional preview cannot prevent stopping the turn or delivering
the authorized Messenger answer. Preview files count against private run
storage while referenced.

### Domain and protocol adapters

The five v1 operations remain the application contract. Existing server
protocols that already own a verified request call `submit_owned` or
`submit_owned_in` inside the facade. The latter preserves the transaction
binding a Process node, Goal cycle or Lab experiment to its inference.
The adapter records the resolved call as `llm_call`. It cannot dispatch a
Work or Conversation profile. It assigns `execution.origin` itself.

| Private origin | Authorized reader and control |
|---|---|
| `internal` | The owning domain checks its exact input and live grant. This includes Process, Goal, Lab, memory, document and contact jobs. An administrative right to inspect direct API calls does not grant access to these requests. |
| `api` | The HTTP adapter preserves the caller's envelope and control endpoints. It binds the role and, when applicable, the token row. The worker rechecks the grant before sending. Replaying a request creates a separate run and copies any sealed media into that run. |

Both use the same file store, leases and settlement as v1. Neither marker
grants control through the generic v1 operations. Native Responses preserves
wire frames in a separate indexed stream within the run. The server records
the upstream identity and first-text time at settlement. A process crash
before settlement can lose the in-memory timestamp. Live inference pages
respect the first committed pause or stop boundary even if late text reaches
the file. An expired HTTP cursor fails with 409 before opening, or with one
`cursor_expired` error event if the response has already started.

The private media adapter binds the physical call permit to the selected
model and source. Detached portrait and dictation records use the call UUID
for private content. Media jobs retain their delivery, polling and callback
rules. Duplex voice retains its session lifecycle and has no text replay.
These protocols do not add fields or commands to v1.

`command` and `respond` recheck access before looking up an existing receipt.
A scoped request key serializes duplicate admissions and decisions. A changed
payload conflicts. The receipt and the decision share a transaction. The
existing inference worker and its leases are the only execution queue.
An accepted authorization can coexist with a manual pause. A resumed tool
turn requires the checkpoint and a valid source lease. Only the tool
owner's receipt can confirm an effect. An uncertain effect requires
reconciliation.

Work can transfer a settled tool journal after the loss of an inference
lease. A reader follows the immediate successor only when Work has recorded
the retry and restoration, the prior interruption receipt matches and the
successor retains the same run and effects. Each attempt keeps its own
conclusion. A fresh retry without that handoff has a separate history.

## Storage and observation

PostgreSQL owns revisions, lease tokens, decisions, references and physical
call accounting. New operations carry an explicit file reference. The server
writes and syncs immutable content before committing its reference. Only the
committed attempt and digest authorize a result read. Missing or corrupt
required content fails closed. A staged file cannot authorize another model
send. Physical calls and logical attempts can reference the same response
body. Work stores a bounded preview for successful migrated text and uses the
exact attempt for full details. Search over those results uses the preview.
Existing inline call inspection pages hydrate only authorized records, with a
128 MiB text ceiling per page. Counts and costs remain SQL projections.

The Chat Documents panel uses an index of up to 100 Document UUIDs per
successful round. It checks delivery, the visible message window and live
Document access before listing a resource. For larger sets and older compact
rounds it reads references in batches of 32 and uses authenticated receipts
when available. The list preserves the latest activity across both formats.
Memory and Goal read the complete ordered tool list and final answer from
the same Work receipt when the inline preview omits the list.

Lab source searches authorize calls before opening the journal. A purpose
narrows the candidates and the system prompt identifies the mechanism.
Search checks up to 1,024 compact calls and 128 MiB of input and result files
per request, including unmatched prompts and skipped rows. On exhaustion
HTTP returns 422 and MCP returns an invalid request error. Neither interface
presents an incomplete search as an empty result.

A single writer per active attempt batches public text into a private
append-only journal. The data and its indexed checksum are synced before
publication. A state revision records the preceding durable text boundary.
Control changes invalidate live readers, which refresh from committed
state. Writer authority is bounded locally and renewed by the worker's
independent lease and grant checks. This implementation assumes the installed
single Rust worker service with shared local disk. The in-memory fence does
not coordinate independent server processes.

`observe` uses exclusive, actor-scoped cursors. A slow reader catches up
from disk. `get` folds the same state and text history into a snapshot.
Neither read initiates a generation. Reconnecting from an old cursor may
require scanning earlier batches to reconstruct producer positions. The
live tail is bounded to 256 frames and 256 KiB of text per slot with at most
128 slots. A batch contains at most 64 KiB of text. The worker flushes
the first visible fragment, pending text at 40 ms intervals and the final
batch before settlement. No debug capture is enabled.

## Operation and recovery

Provision `/data/runs` as private storage with directory mode 0700 and file
mode 0600. The installed Linux store requires descriptor-relative access,
atomic publication and durable sync. It currently allows 128 MiB and 2,048
files per run and at most 32 MiB for one JSON object. Each write must leave
at least 5% of the volume free, capped at a reserve of 128 MiB. Operators
must monitor total usage.
Restore the volume and the matching database backup together.

The trace retention worker expires replay only after settlement, delivery
clearance and the configured trace cutoff. It marks expiry in SQL before
deleting text. A stale cursor requires a fresh snapshot. Inputs, committed
results and referenced blobs remain available. Unreferenced blobs inside an
existing run currently count against its quota. A bounded sweep uses the
admission lock and a 24-hour grace period to discard orphaned runs and
superseded staged results.

The compact JSON admission limits are 8 KiB for the request projection and
64 KiB for the source authority, including every Messenger input UUID.
Oversized proofs fail admission without truncation. An approval checkpoint
adds at most 5,000 wait UUIDs, fixed control fields and a digest. Its encrypted
transcript has a 4,000,000-byte plaintext limit. On migrated Work attempts the
encrypted approval, tool and recovery records live in private blobs. Their
SQL references identify the digest and field. A read verifies the exact
Work, attempt, run, inference and effect identities before using the record.
Historical encrypted records can still be read inline. Work metadata overrides above
4 KiB use a private blob bound to the committed attempt. Longer tool lists
come from the original committed receipt. A failed Work, including a denial
after a successful provider call, stores its own private failure projection.
Its detail reader cannot restore the suppressed provider answer. If the
volume cannot store that projection, Work still records the failure and
leaves the detail unavailable.
