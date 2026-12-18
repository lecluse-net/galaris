---
title: 'Rust agent execution engine behind the v1 facade'
type: refactor
ticket: ''
created: '2026-12-15'
status: built
baseline_revision: '3fba17eaf1b9afddb3b0a71da3a075d7ac960d75'
route: full
route_source: auto
risk: high
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
context:
  - project/plans/facade-execution-agentique.md
  - project/plans/agent-execution-v1/schema.json
  - project/plans/agent-execution-v1/examples.json
  - project/decisions/0335-unified-rust-agent-inference.md
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem.** The current worker, Work and Conversation keep large overlapping payloads and expose different execution boundaries. Streaming through SQL couples persistence load to output frequency.

**Approach.** Build the Rust engine first. Use a single application and test facade, adapt the installed drivers, separate durable control from run content and share bounded live observations. Preserve existing HTTP and WebSocket clients while migrating server paths.

**Success signal.** Work and a conversation round can each submit, observe, approve once, reconnect after a restart and recover the same outcome through the five calls with one confirmed effect and no SQL traffic per text fragment.

## Boundaries & Constraints

**Always.** Preserve permissions, transaction ownership, leases, budgets, historical reads, delivery checks and cost per physical call. Work owns the tree and scheduling. Use the existing checkout with its current changes intact.

**Never.** Introduce a second scheduler, infer effects from text, expose private frames, credentials or file paths, send real provider requests from tests, deploy, commit or rewrite historical rows. Client-wide migration follows engine qualification.

## I/O & Edge-Case Matrix

| ID | Scenario | Input / State | Expected behavior | Failure |
|---|---|---|---|---|
| A | Direct | Model with optional explicit harness | No dispatcher, no tool execution for a plain inference | Reject unsupported options before sending |
| B | Profile | Agent with authenticated Work or round | Resolve full profile, dispatch both, PLAN only for Work, END only for eligible rounds | Reject invalid route |
| C | Controls | Prepared, running, waiting, paused | Start once, preserve waits across pause, stop fences later output | Stale commands fail |
| D | Approval | Repeated submit or response | Same receipt, one mutation | Changed content conflicts, revoked rights deny |
| E | Reconnect | Last cursor, slow reader or crash | Resume durable events, one terminal per producer | Expired cursor refreshes, missing content fails closed |
| F | Old run | Existing SQL data | Retain access, recovery and accounting | No automatic retry of uncertain effects |

</frozen-after-approval>

## Code Map

- `back/app/agent/mod.rs` owns the application entry. `back/app/harness/{contracts,events,inference}.rs` already validates driver completion and preserves usage.
- `back/app/llm/store.rs` owns admission, claims, commands and recovery. `store/journal.rs` also powers partial restoration. `worker.rs` protects private results and `worker/chat_journal.rs` coalesces Chat.
- `back/app/dispatch.rs` supplies both decision functions. Reuse Work reservation and Conversation enqueue transactions in the respective `execution.rs` files.
- `back/app/llm/worker/tests.rs` and `back/bridge/claude_agent/tests/model.rs` provide synthetic network boundaries.

## Tasks & Acceptance

**Execution**
- [x] `back/app/agent/execution/` and `back/app/harness/` — implement closed v1 envelopes, five operations, replay-safe control and typed projections. Exercise reference dialogues and invalid inputs.
- [x] `back/app/llm/{store,worker}.rs` and `back/app/llm/store/` — connect a real no-tool driver path first, then handle waits, retries and cancellation through existing execution and authority checks.
- [x] `back/app/llm/{models.rs,store/}`, `back/core/storage/compose.rs`, `back/core/dbadmin/backup/` and `bin/` — implement bounded SQL control, private run files, batch durability, shared live reads, recovery, provisioning, retention and restore. Preserve legacy readers.
- [x] `back/app/{work,conversation}/execution.rs`, `back/app/dispatch.rs` and dependent readers — connect both profiles, approval and settlement, remove duplicate payloads on migrated paths. Preserve existing controls.
- [x] `back/app/{agent,work,conversation,llm}/` and `back/bridge/claude_agent/tests/` — qualify A–F with synthetic providers, disposable PostgreSQL, actual persisted effects, fault injection and concurrent readers. Document implemented boundaries in `project/decisions/`.
- [x] Route Work and Conversation through the same admission for Claude, independently operated OpenAI Messages, Deep, incoming images and external messaging. Preserve owner control and verify recovery without sending twice.
- [x] Migrate Process, Goal, Lab, background inferences, HTTP clients and specialist media. Check the owning domain's result, live grants, cancellation and recovery.
- [x] Qualify the application flows, harden the test provider for Rig, and check for admissions outside the facade.
- [x] Exercise the assembled Vue, Rust and PostgreSQL stack with a local model. Reopen Chat during approval and verify the resulting task, Work dispatch and journal.

**Acceptance Criteria**
- When the same answer arrives in 10 or 10,000 parts at equal duration and actions, SQL writes for streaming shall remain zero.
- When a client resumes at a confirmed cursor after failure, it shall receive every remaining authorized event once without a new generation.
- When termination is malformed, the facade shall emit a single failed conclusion and preserve observed usage.
- When a lease is lost, the previous writer shall be unable to publish or settle the next attempt.

## Implementation Notes

### Fifth delivery — browser to installed service

The current checkout at `b17f16862755b409c28ad3b3537491bb97a95cad` contains
the four earlier deliveries and unrelated work. Keep their changes intact.
This verification must reach the production Vue bundle and installed Rust
server over real HTTP and WebSocket connections in a disposable network.
Only the external model is simulated. Never touch the installed site's data.

The step 3 implementation handoff owns **only** the browser journey
`back/tests/agent/browser.mjs`. The orchestrator owns Compose, test wiring,
the fixture, the provider, execution, diagnosis, review and documentation.
Use `back/tests/events-browser.mjs` as the working login and Chromium
reference. Use the existing Playwright dependency, a desktop page, and
the production bundle at `http://localhost:8484`. Export one async function
`exercise(reader, provider)`. The reader object has email, password, room
(UUID), project (integer), task (integer) and agent (integer). The model driver exposes
`provider.check(n)` to synchronously assert n completed physical requests,
throwing on any mismatch. The orchestrator imports your function and
handles the driver lifetime. Do not start a server or run a build.

- Use the real login and open the seeded task's Conversation tab. The
  project tool is authorized only in that context. Send
  `Create a task in project <project>` where the placeholder is the decimal
  ID. Wait for the actual permission
  request for `project_create`. Reload before deciding. Check that the
  decision is available again, then call `provider.check(1)`.
- Approve once through the real UI and expect the assistant reply
  `The synthetic task was created.` in the conversation. Reopen the room
  and verify a single copy of that answer and `provider.check(2)`.
- Send `@work Summarize the synthetic coastal survey.` through Chat.
  Wait for the server to post the success notification. Verify the Work
  result `The synthetic coastal survey is complete.` from the UI, through
  the Work panel or detail if the notification does not include it.
  Leave the final generation count to the orchestrator.
- No HTTP stubs, direct database access, injecting store state or arbitrary
  sleeps. Fail on browser runtime errors, blocked requests relevant to the
  journey and server errors. Keep diagnostics short and free of tokens and
  prompts. Always close the browser. Confirm applicable UI strings, paths,
  permissions and waits against this checkout and report any assumptions.

The orchestrator will run the assembled journey with disposable PostgreSQL,
verify one approved task and one Work outcome in the database, and compare
admissions, physical calls and compact references. Run and document the
isolated test command and any justified deviations from this plan.

The assembled journey exposed an intermittent refusal after approval. The
task creation was already committed, but only one physical call reached
the provider. A second session holding a shared lock on the direct room
reproduced the underlying issue in PostgreSQL. The existing upgrade with
`SKIP LOCKED` returned zero rooms even though the membership was unchanged.
The regression scenario holds a foreign-key reader lock across recovery
after the Project commit. The original Rust worker stopped with one
generation where the scenario requires two.

For eligible internal Chat and Deep requests, acquire the room lock before
checking the source and grants in the admission transaction. Repeat this
order in the new transaction that processes a provider reply. No room
lock spans the provider call. The same owner, membership, tool grant and
lease checks still apply. The test waits for an actual lock conflict and
then releases the reader. It checks the original operation, exact receipt,
two paid calls and a single terminal result after reconnecting.

The failing worker test passed after the change on the same initial
build context with the five revised Rust files. All thirteen selected
PostgreSQL scenarios passed across the focused runs. They include actual
revocation, Chat stop, private memory, Deep, source leases, the durable
Work dispatcher and the browser approval path. The offline debug binary
needed a larger thread stack and a disposable file root for screenshot
consent. The updated test kept its screenshot assertion intact.

The local Docker store was missing a layer in the console helper build.
The standard `make tests ARGS=--agent-browser` stopped before setup.
The isolated runner used a temporary Compose override with one no-op
before the console helper working directory to rebuild that stage.
The repository Dockerfile and installed services were left untouched.

The final release images passed twice in parallel on separate internal
networks with fresh databases. Each Chromium session restored the same
permission after reload, approved one task, reopened Chat, received the
dispatched Work result over Socket.IO and matched all three message IDs
with storage. Five physical calls matched four admissions. All eight
input and result file hashes matched. Both runners removed their stacks.
`make docs-prepare` passed, including the architecture and import checks.
This qualifies the direct Work route through the assembled UI. Other
routes retain their own Rust, component and protocol coverage.

The test binary also compiled from the live checkout after concurrent
Dream test updates. The older disposable template lacked the Project
function `project_file_readers` added during this work. PostgreSQL reported
the missing function in two tests. After adding Project's declared SQL
function to a fresh copy of the template, all twelve Chat, Deep and
authority scenarios passed on the updated binary. The two independent
browser runs used DbAdmin on empty databases and required no SQL repair.

### Fourth delivery — application and harness qualification

The approved v1 contract, the first three deliveries and their tests already
exist in the working tree at `3ff5868f`. Preserve the existing changes. This
stage checks a real tool round, a direct request, and the difference between
a provider retry and an observed receipt. Do not change the five operations
or the example dialogues.

The implementation handoff for this stage owns a **test-only scripted Rig
provider**. Keep it reusable from the Rust agent and Chat tests, analogous to
the local Messages server used by the official Claude CLI. Replace only the
upstream HTTP provider. Use the actual model request and a finite ordered
script of expected exchanges. Support streamed text in pieces, a tool call,
and an incomplete or failed response. Make unexpected, extra and missing
generations fail the test, even when an Axum task handles the request. Keep
request capture bounded. No production switch, external endpoint, new
dependency, or credentials.

Use the script on two existing journeys. Adapt the direct worker tests in
`back/app/agent/execution/tests.rs`, preserving malformed-stream usage and
the assertion that reconnecting does not pay twice. Adapt the approval-only
Chat journey in `back/app/chat/message_router/tests/directory_http/approval.rs`
and its setup in `directory_http.rs`. Match the actual tool call identity
and tool result on continuation, ensure the authorized effect is durable
exactly once and the provider sees no extra generation during recovery.
Keep unrelated directory scenarios intact. Add a focused negative check
that a script mismatch cannot look successful. Keep this handoff within
those tests, the test provider and any necessary test-only module declaration.

The orchestrator owns the checkout-wide audit, browser and database runs,
builds, independent review, documentation, fixes outside the test harness,
and this plan. Do not start a build or change the plan in the implementation
handoff. Return the filters needed for unified verification. Use
`git diff --check` and review the edited test logic locally.

The audit identified additional consumer guarantees for this review.

| Journey | Observable guarantee |
|---|---|
| Two approval checkpoints | The attempt ID accepted by a command must match the latest producer reported by observation, including under a manual hold. |
| Chat documents | A document mentioned only by a successful tool in a delivered round must appear in its own room window if still accessible. Keep private tool data off the list, skip suppressed replies and respect revocation. |
| Lab sources | HTTP and MCP must recover authorized compact calls, apply the same system prompt and search checks as historical calls, skip expired evidence and preserve pagination. |
| Memory and Goal | Recover ordered tool names from the exact committed Work result even when a long list is absent from the SQL preview. Explicit memory writes must still suppress automatic capture. |
| Chat recovery UI | Exercise the live component with the current resource routes. Never fetch resources for an unacknowledged message. |

#### Qualification evidence

The admission audit found no remaining direct production caller outside the
facade in the inspected Rust domains. The JSON contract and examples match
the four approved dialogues byte for byte. All 41 frames were accepted and
39 invalid variants were rejected. No runtime injection setting was added.

The pre-change implementation accepted a command directed to an old producer,
returned zero documents for a delivered tool-only reference and found one
eligible planning call instead of two. Tests against the corrected engine
rejected the command, returned the same Document page with either storage
format and found both calls. The two-wait fixture inserts synthetic control
positions. The separate approval test runs real workers and counts the
durable project task after recovery.

The Rig worker delivered 100,000 bytes in both 10 and 10,000 fragments. SQLx
counted zero statements during each measured live interval. Admission,
settlement and timed lease renewals are outside this comparison.
The six bundled Claude CLI scenarios used loopback servers. The multimedia
mount test used writable and read-only aliases of the same isolated store
and verified that a failed admission made no physical call.

The browser reviewer exercised 90 distinct Chromium scenarios with real Vue
and Quasar components and simulated HTTP and WebSocket boundaries. After
repairing the stale fixture, all seven recovery scenarios passed. A focused
rerun and two negative mutations verified the stronger receipt assertion.
The fifth delivery covers the assembled browser and installed Rust service
for Chat approval and a dispatched Work.

The independent review's six findings were addressed. Across the focused
checks, 66 distinct Rust tests passed, including 41 on disposable PostgreSQL
and six with the official CLI. The post-review binary passed 19 unit tests
and 21 database scenarios, including Chat dispatch and ordered Work planning.
These counts exclude overlapping reruns. Rust tests used an offline debug
binary in isolated containers and synthetic providers.

`make typecheck` passed, including 562 frontend tests and the translation
checks. `make docs-prepare` regenerated the project maps and verified the
bilingual corpus. `make architecture-check` verified the maps and static
contracts, then Docker failed to mount a cached console helper layer.
The same 34 archived architecture tests passed in isolation with a no-op
build step in temporary copies of both Dockerfiles. The checkout recipes
are unchanged. No deployment or repository-wide validation was performed.

### Third delivery — domain and protocol clients

Baseline on 2026-12-16 is the working tree at `3ff5868f`, including both
previous deliveries. The approved JSON dialogues and five operations are
unchanged. Admission uses a private, source-bound adapter for clients whose
frozen contracts already carry a server proof. No client can choose the proof.

| Journey | Owner and verification |
|---|---|
| Process and assessed tool inputs | Process owns node and attempt identity. Replay a stopped node and an authorized dossier. Require exact input and output receipts. |
| Goal and Lab | Recheck the active cycle, document revision or detached experiment. A lost receipt cannot initiate another paid generation. |
| Direct and compatible HTTP APIs | Keep authentication, prepared requests, explicit replay, actual wire frames and terminal semantics. A token must not unlock an unrelated owner's run. |
| Background calls | Check the original document, memory, contact and topic jobs under their own grant. Keep compact references, ordered evidence and historical reads. |
| Specialist media | Preserve the physical permit, delivery and billing of each protocol. Verify image and audio paths with synthetic media. |

Use the isolated Rust test binary, PostgreSQL and loopback providers to exercise
these entry points. Review visibility, immutable conclusions, revocation,
bounded storage, retention and orphan cleanup against the saved baseline.

#### Client qualification

The corrected offline builds passed 153 distinct targeted tests, including
86 unit checks and 67 scenarios with disposable PostgreSQL 17 and local
providers. The final test binary (SHA-256
`82136ba9cb5563663289761f07e2fa0f1e35c97a04d76ef1dcba5b2e4886321f`)
passed 15 database scenarios including the last two fixes and the round
export. Repeated filters count once. The normal Rust server passed
`cargo check --locked --offline` with warnings. `make docs-prepare` passed
the bilingual corpus, maps and architecture checks after a concurrent
source change invalidated the first snapshot. `git diff --check` passed.

- A revoked token blocked a queued replay before any physical call was
  created. The HTTP observer withheld a late fragment written on disk
  after a stop. A fresh reader could still retrieve earlier content.
- A Chat round exported its delivered answer to its owner. A different
  user received no calls. The old SQL-only projection had empty text.
- Rig delivered 100,000 bytes in 10 and 10,000 parts. SQLx observed zero
  statements in each short live window before settlement. This measurement
  excludes admission, periodic checks on longer runs and HTTP page reads.
- The production build excludes the old inline creation helper. The two
  production call sites for file-backed admission are in the agent facade.
  The existing public examples and five operations are unchanged.

Browser flows, real provider accounts and a full application validation
were outside this targeted server run. The independent review and its
resolutions are recorded below.

### Second delivery — profile adapters

The continuation starts from the saved working tree at `858f88e2`. Review the
delta against that snapshot so the earlier engine and concurrent changes are
preserved. The public v1 schema remains unchanged.

| Journey | Required evidence |
|---|---|
| Work through Claude or a managed OpenAI Messages endpoint | One send, correct physical receipt, authorized result after settlement, no replay after cancellation or lease rotation |
| Deep and an ordinary Chat round with a canonical image | Revalidate access, retain only the source URI, keep unpublished content private and resume from a durable cursor |
| External sender and Chat Work preparation | Keep contact consent separate from Chat identity, preserve output correction and one authorized Work |
| Cleanup and compatibility | Retain unresolved calls, recognize detached gateway parents, read old inline records and keep the new SQL projections bounded |

The installed CLI and all providers under test run on isolated loopback.
The third delivery covers the remaining domain and protocol clients identified
during the second delivery.

#### Adapter qualification

The independent BMAD reviewer examined the working-tree delta against the
saved engine (`review.diff` SHA-256 `6483c5d98e81def49c1a63fb962730dc7de59965a2483e99a7179627d4b16aae`).
The seven corrections are recorded below. An additional Chat-to-Work test
exposed a planner that still read a label and an objective from the inline
SQL result. Work now resolves the exact successful preparation receipt and
verifies its contents before launching the plan. The HTTP journey passed
after the fix, including planner questions and resumption.

The corrected offline Rust test binary has SHA-256
`fc2b73f21ac0bc32a8e452caae6ce2b7e661d12cf944cb7c7e358a51cc47ceef`.
The tests used disposable PostgreSQL 17 instances initialized by Rust
DbAdmin, local provider doubles and the pinned Claude Code 2.1.328 CLI.
Groups using the same provider catalogue code used separate databases.
All 162 distinct targeted tests passed on that binary, including 85 unit
checks, 71 PostgreSQL scenarios and six standalone official CLI scenarios.

| Journey | Observation |
|---|---|
| Deep replay | For the same text in 10 and 10,000 fragments, the initial reference and the submission kept the same PostgreSQL row versions until the next activity. Every fragment replayed once across pages. Each batch still reads the current grant and lease. |
| Claude and managed actors | Reattachment retained the original attempt. Denied actions and late answers did not publish. A billing correction changed the verified parent snapshot. |
| Conversation | Revoking image access suppressed the result. Forked Chat history came from the canonical conversation. The external delivery tests rechecked each destination and isolated a transcript with an invalid digest. |
| Tooling | `make docs-prepare` passed. The architecture command passed the project map, dependency and import-cycle checks before a missing Docker overlay layer prevented the archived test stack build. In a separate Python 3.14 container the seven agent AST checks and 27 architecture tooling tests passed. |

These are targeted backend and CLI checks. Browser qualification, remote
provider behaviour and the complete release build remain outside this run.

The original planning baseline precedes unrelated concurrent repository work. HEAD at approved implementation start is `86b71d34b9aa235f4105ef7a78a588d570435f1e`. Preserve the existing changes, including DbAdmin, Dockerfile, llm/mod.rs and the test runner.

## Plan Change Log

- 2026-12-15. The first release build hit a syntax error in a concurrent server change. The retry started two large compiler processes on an already busy host. The focused checks use a single offline Rust test binary with a separate PostgreSQL 17 process on loopback. A disposable fixture combines the converged access views and the two execution tables from the generated Rust catalogue. This checks execution against PostgreSQL. Full schema convergence is a separate check.

## Review Triage Log

### Fifth delivery

An independent BMAD quick review examined the new browser journey, fixture,
runner and test instructions. SHA-256 of the scoped diff before review was
`695817be4e4862829c8a65a281bc2bef1d3e1e47c2f108c2a7e8adc847b63e55`.

| Verdict | Evidence and correction |
|---|---|
| Patch | File pairs did not prove admission. Require four distinct admissions with matching identities and link all five physical calls to them. Both Chat calls must share one attempt. |
| Patch | A task created before the human decision could pass. Require the decision before or at the creation event and a nonempty encrypted receipt. |
| Patch | Storage checks could miss a broken application reference. Compare the inference, attempt and digest of both persisted results to their physical calls before hashing files. |
| Patch | A different message carrying the same text could satisfy the check. Compare the browser's permission, answer and notification IDs with PostgreSQL, including room, interaction and Work linkage. Require a single notification. |
| Patch | The simulated provider could print tool arguments via a nested exception. Keep only the generation number and discard raw fixture parsing errors. |

Five independent mutations passed the original SQL checks and failed the
revised checks in rolled-back transactions. Each changed one of the admission
identity, decision timestamp, Chat attempt, Work inference and notification
link. A separate injected tool argument mismatch failed at generation two
without exposing either the arguments or the diagnostic marker.

An independent follow-up review covered the concurrent reader fix.
The test now observes active blockers through `pg_locks` to avoid a stale
statistics snapshot. The reply transaction locks the room before the
approval owner, including a first tool call with no prior receipts. The
reviewer verified that order and found no remaining issue in the patch.
The scoped Rust delta from the failing build has SHA-256
`de3169b0cc1e25ab5f597bb2c5b322fb886476b69a4590d3fa0c01fdf2cd6a18`.

### Fourth delivery

An independent BMAD quick review examined the application and harness delta.
The SHA-256 of the reviewed snapshot was
`64190733913f4d36a594005839123fd2e82d2d0496621e717f119964cac73c86`.

| Verdict | Evidence and correction |
|---|---|
| Medium, patch | The unindexed Chat panel returned a null activity for the same document. Carry the latest delivered round timestamp through the fallback query and compare the entire page. |
| Medium, patch | The Lab purpose filter missed Goal and outcome reflection. Bind the two purposes to their mechanism markers and map the closed Goal choice on listing and import. |
| High, patch | A historical tool entry could mention a Document even when delivery was suppressed. Require a successful delivered round and check the same receipt before and after delivery. |
| Medium, patch | The compatibility query loaded every transcript since the anchor. Page references, skip unrelated tool sets and read only authenticated receipts when available. |
| Medium, patch | Unmatched prompts could exhaust disk reads. Cap the compact calls and file bytes before opening body data for both HTTP and MCP. Report exhaustion explicitly. |
| Medium, patch | Checking only the pending prefix missed a raw client identifier in Chat. Reject any anchored read before the receipt and require the canonical message afterwards. Two injected regressions failed the browser test. |

### Third delivery

The independent BMAD reviewer examined the server adapter delta against the
saved checkout. The original review snapshot has SHA-256
`c463f1fe8e46a68a8b3265eae1ef4f523111af8f2d6f7b2f84ebf0dcff574990`.

| Finding | Resolution |
|---|---|
| Lab started a private execution through the old SQL message writer. | Keep Lab progress with the experiment and retain its simulated tool receipts. |
| A late file batch could cross a committed stop. | Fence active writers, refresh invalidated readers and enforce the first held boundary on live HTTP pages. |
| A queued direct call could outlive its token. | Bind the grant at admission and recheck it before authorizing a physical send. |
| Native Responses wrote provider metadata during streaming. | Keep identity and timing in memory and record them in the settlement transaction, including handled failures. A crash before settlement may lose the first-text time. |
| An expired cursor could silently close an HTTP stream. | Return 409 at opening or emit a single error on the already open stream. |
| A compact document analysis could accept substituted inline content. | Require the committed answer digest and reject forged input. |

During integration the Goal fixture responded to ordinary tools as if they
were routing requests. It now recognizes the routing schema. A separate Goal
test now checks both the hidden deadline under global pause and the original
deadline after restoring the runtime setting. A text round also exposed an
export path that read empty inline fields. Resolve the authorized page from
the committed journal before returning it to the caller.

### Independent adapter review

| Verdict | Verified evidence and correction |
|---|---|
| High, patch | The first Deep preview adapter wrote a cursor and an event per batch. Fragment count must not control SQL writes. Keep the durable text journal separate from delivery and activity controls. |
| High, patch | A missing outbound transcript could hold the oldest pending Messenger item indefinitely. Record a skipped delivery without sending and release its lease. |
| High, patch | A storage failure after a remote Deep response could publish a message despite failed settlement. Gate publication on the actual successful receipt. |
| High, patch | A missing queued Deep input could roll back each promotion. Commit the storage failure and close the job before sending. |
| Medium, patch | A correction to a detached Claude invoice did not reach snapshot totals. Include the verified parent attempt in the aggregate and preserve the original event. |
| Medium, patch | The managed stream dropped metering when a response failed the closure check. Retain the sanitized error and observed usage while discarding drafts. |
| High, patch | An expired Claude approval could leave the observer paused. Append the owner's failed state and retain the previous attempt receipt. |

- The schema and examples embedded in the Rust image match the approved files byte for byte. The four reference dialogues accepted 41 frames and rejected 39 invalid variants.
- A first integrated pass exposed an omitted generation and sequence in the retention fixture, a missing producer on text replay and rejection of the planner's recursive child schema. It also exposed readers and fixture assertions that assumed an inline prompt. Check the original contracts by loading their committed content.
- A failure authorized by Work can override a successful provider result. Store the exact failure separately and reject attempts to read it as the original answer.
- Work recovered an approved mutation after an expired inference lease but an observer of the original approval still saw an interrupted generation. Check both the old attempt and the new attempt, and preserve the single committed effect.
- A private memory summary and a process input assessment decoded their parent from the SQL projection. Reload the exact frozen request under the original lease before checking authorization. A sequential plan now verifies the previous leaf's full receipt on disk. A process test covers disabled, approval-gated and immediately enabled tools separately.

### Independent review of the engine diff

| Verdict | Verified evidence and correction within the existing contract |
|---|---|
| High, patch | The Work owner can still refuse a completed tool response at publication. The observer checked ownership but did not check this final authorization before returning the provider result. Gate publication on the Work receipt. |
| High, patch | Replay passed no absolute deadline to the new operation. Apply the same effective deadline check used at admission and exercise an expired request. |
| Medium, patch | The installed serde_json features include preserve_order. Sort object keys recursively for the request digest and keep array order. |
| Medium, patch | A pending deferred batch recorded control before the current physical usage was finalized. Record the wait after charging the call in the same transaction. |
| Medium, patch | Retention skipped expired batches when numbering the conclusion. Retain the producer position when retiring text and compare snapshots before and after purge. |
| Medium, patch | Reconstructed conclusions used live billing rows. Use the existing frozen usage for the result, leaving live corrections in the aggregate snapshot. |
| Medium, patch | Actions were calculated from state and level alone. Filter them with the current owner permissions and phase checks. |
| High, patch | The Work approval summary suppressed the entire target description. Use the authorized, redacted preview without exposing sealed tool arguments. |
| Medium, patch | The text purge selected only three terminal states and missed superseded attempts. Apply the same delivery clearance to finished predecessors with a verified successor. |
| Medium, patch | Journal measurements cannot detect arbitrary per-fragment SQL reads. Count SQLx executions through the real worker and observer while the provider holds settlement. The separate Work and Chat journeys verify actual mutation counts. |

## Design Notes

See [decision 0340](../project/decisions/0340-agent-execution-journal.md) for the migrated routes, storage bounds, operational limits and remaining adapters. The internal facade is implemented in [app.agent.execution](../back/app/agent/execution/mod.rs). The contract remains in [the v1 specification](../project/plans/facade-execution-agentique.md).

Use `execution_id` for the logical run, `attempt_id` for its journal and `call_id` for each billable request. Publish only durable batches. A committed SQL reference determines which final content is valid. Readers must survive loss of the RAM cache. Keep debug capture off by default.

## Verification

- `make tests ARGS=app::agent::execution` and focused store tests, then `make tests-rust-agent`, `make tests-rust-work` and DbAdmin integration tests for persistence changes.
- Compare SQL counts, disk bytes, peak memory, first text, p95 delivery and reconnect latency with identical fixtures. Record any unverified paths.
- `make typecheck`, `make docs-prepare`, `make architecture-check`, `git diff --check`. Isolate unrelated existing failures.

### Measurements on the disposable fixture

The [comparative test](../back/app/agent/execution/benchmark.rs) delivers the same 340,000 bytes in ten bursts scheduled 40 ms apart. The reader reconstructs the exact answer during delivery and again from the first cursor. Both file runs preserved the SQL row versions of the inference, attempt and call during streaming. SQL still records admission, control, accounting and settlement.

| Journal | Fragments | New SQL events | SQL bytes after settlement | Run bytes | First text (ms) | Burst p95 (ms) | Replay (ms) |
|---|---:|---:|---:|---:|---:|---:|---:|
| SQL | 10 | 10 | 182,508 | 0 | 7.3 | 14.2 | 2.0 |
| File | 10 | 0 | 3,557 | 702,840 | 37.8 | 104.3 | 8.9 |
| SQL | 10,000 | 10,000 | 6,693,948 | 0 | 2.2 | 13,564.3 | 427.8 |
| File | 10,000 | 0 | 3,557 | 703,017 | 26.8 | 53.7 | 14.7 |

This is one local run with disposable PostgreSQL on tmpfs, container storage and concurrent builds. The SQL baseline records every fragment. A previously batched Chat stream has a different baseline. SQL size sums selected rows via `pg_column_size` and excludes indexes and WAL. The maximum sampled live text was 238,000 bytes for each file run.

A second comparison started one fresh debug test process per case and read its Linux resident high-water mark. This includes the executable and allocator. It excludes the separate database and filesystem cache. Both comparisons found slower first text and slower low-fragment delivery with files. Recheck latency and memory on the target volume before setting performance objectives.

| Journal | Fragments | Peak RSS (KiB) | First text (ms) | Burst p95 (ms) | Replay (ms) |
|---|---:|---:|---:|---:|---:|
| SQL | 10 | 88,628 | 5.4 | 6.4 | 3.3 |
| File | 10 | 103,856 | 18.1 | 18.1 | 8.0 |
| SQL | 10,000 | 89,696 | 2.1 | 4,660.5 | 256.4 |
| File | 10,000 | 102,792 | 16.0 | 31.0 | 8.2 |

### Evidence collected

- The Rust DbAdmin upgrade fixture converged from the legacy catalogue and converged again without further schema changes. The test service used a clone of that database.
- The Chat approval scenario interrupted the workers before and after the write. It verified the same decision receipt, cursor replay and exactly one business effect. The directory scenario exercised file delivery and a fresh access check.
- `make typecheck` passed including the Rust targets, frontend types, 562 frontend tests and translation checks. `make docs-prepare` passed for both languages.
- The standalone backup and restore, standard backup, named volume and qualified release tests all passed. Architecture checks passed, including 34 archived reference tests. A missing Docker overlay layer required rebuilding the two test image recipes with an extra no-op before the console helper stage. The checkout recipes were left intact.
- The Rust test binary passed 286 tests across Agent, Work, Conversation, Chat, LLM, harnesses, Claude adapters, storage and DbAdmin. The separate database checks are scoped to affected contracts. The full browser executor and official CLI suites were not run.
- Work replay after a worker restart and a later lease expiry returned distinct, ordered conclusions for the interrupted and replacement attempts. The original approval cursor reached the same final state. One contact was created and each physical call was accounted for.
- Across the incremental checks, 404 distinct Rust tests passed including 105 PostgreSQL scenarios. These counts deduplicate retries and overlapping filters. After independent review the final build passed 45 focused unit checks and 11 targeted database scenarios. The release test wrapper was replaced for these checks by an isolated offline debug binary after concurrent builds and a missing Docker cache layer. Browser and official CLI qualifications remain separate.
- The [Rig streaming test](../back/app/agent/execution/benchmark/worker_stream.rs) used a loopback provider, real admission, live observation and settlement. From the first provider burst until the observer received all 100,000 bytes, SQLx reported zero statements for 10 and 10,000 fragments. The test checks that query counting is active and holds back the final provider event until it measures the live window. Longer runs renew leases and check rights by time. The mutation checks use separate Work and Chat scenarios.
- The Work revocation check let the provider finish successfully while the Work publisher was stopped. No answer was visible before the publishing decision. After revocation and publication refusal, both snapshot and reconnect returned forbidden. Direct replay after a billing correction and retention kept the exact producer, sequence, conclusion and cursor.

| Matrix | Passing regression evidence |
|---|---|
| A | `postgres_direct_control_and_reconnect_preserve_one_billable_generation`, `postgres_agent_call_rechecks_harness_revision_and_effective_capabilities` |
| B | `work_execution_projects_only_a_choice_permitted_by_its_dispatcher`, `driver_declarations_set_the_route_and_effort_matrix`, `postgres_work_http_plan_sequence_runs_ordered_leaves`, `postgres_chat_http_plain_work_uses_the_durable_dispatcher` |
| C | `postgres_chat_stop_suppresses_live_and_durable_unpublished_replies`, `postgres_work_http_explicit_exec_uses_its_effort_and_keeps_one_durable_call`, direct control scenario |
| D | `postgres_chat_approval_survives_worker_loss_without_repeating_the_effect`, `postgres_work_approval_binds_parked_operation_and_current_permissions`, explicit Work scenario |
| E | `independent_readers_can_fall_behind_the_window_and_join_the_live_tail`, `revoked_owners_cannot_publish_or_overwrite_the_next_attempt`, `malformed_tail_keeps_first_completion_usage_but_never_publishes_success`, direct and Work replay |
| F | `postgres_inference_historical_owned_protocol`, `postgres_work_legacy_recovery_preserves_unconfirmed_effects_without_replay`, `postgres_inference_leases_receipts_and_partial_output` |
