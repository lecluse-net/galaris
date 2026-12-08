<p align="right"><a href="../../fr/components/claude-agent.md">Français</a> · <strong>English</strong></p>

# Claude Agent Harness

## Embedded Claude Agent

The backend installs the Python SDK and starts its local executable. **Claude Agent** is
preselected under **General → Harness** when you create an agent. The API and the
`agent_create` MCP tool use the same default. You can select Pydantic AI for work items.
Existing agents keep their assigned harness.

Calls use the local Galaris gateway. Use the LLM log to find the work item attempt.
External MCP tools use the Service connections and function permissions for the work item. Approvals use the standard approval interface.
See the [execution flow](../architecture/flows/agent-execution.md).

### Conversation routing

Standard Chat and turn-based voice use Pydantic AI. `@deep` opens a direct session with
the agent’s harness, including Claude Agent. Audio-to-audio voice uses the selected
realtime provider. Earlier exchanges remain visible. A pending standard round without
recorded effects can run with Pydantic AI.

If a Claude Work loses its worker before its first tool effect, the scheduler can restart
execution with the same run identity and request budget. If the final result is already in
the checkpoint, the replacement worker retrieves it without a model call.
Changes to the request limit apply to new work items. A resumed execution keeps its recorded
limit and counts earlier attempts' calls.

A work item interrupted after creating a document can resume from its recorded receipt on either
embedded harness. Galaris checks that the tool is still authorized and the agent can still
read the document. Recovery uses the existing receipt without repeating the creation. If
the receipt is missing or these checks fail, recovery stops before another model call.
It keeps the original tool budget and accounts for previously recorded operations.

The SDK receives messages literally. It forwards Claude Code commands and file mentions
as text. The CLI model name is internal to the transport. The gateway calls the model
admitted by Galaris.

The gateway translates Anthropic requests to Chat Completions and applies the reasoning
and cache controls supported by the provider. It forwards text cache breakpoints for
Claude models through OpenRouter and reports available cache counters. Native Anthropic
extensions, including reasoning summaries, depend on the provider's transport.

A recorded tool authorization pauses the loop before the next model call. If the SDK
transcript is unavailable, Galaris resumes with the original message and recorded
receipts. A work item that reaches its request limit retains a diagnostic with its recorded effects.

Each CLI run uses a private workspace in a 256 MiB temporary volume. The volume is removed
when the container stops. If a worker is killed, its CLI stops and the next execution
removes the abandoned workspace. The backend log records the run, attempt, phase, exit
code when available, and predefined diagnostic categories. Raw CLI output stays private.
Work items and `@deep` sessions in each backend container share the `CLAUDE_MAX_PROCESSES`
limit of four processes by default. Excess runs wait for a slot before loading
attachments, restoring the transcript on disk, and starting the CLI. Cancelling a
queued run skips attachment materialization. Resolving an approval that needs no
further inference requires no slot.

### Memory and Console

With an active SSH Console, work items and Deep restore Claude's notes from an
encrypted snapshot under `console://.claude/memory/`. The feature uses the
agent's existing Console connection. The same requester can recover the notes
in a new session. Working notes are private to the agent and requester or contact.

Galaris Memory also supplies relevant facts for work items and Deep turns. Claude
can search authorized memories and record a preference or decision using
`memory_remember`. Claude can use Galaris Memory when the Console is unavailable.

### Continuity in Deep conversations

Deep reads the linked Console checkout's root UTF-8 `CLAUDE.md` through File Sharing,
up to 32,000 bytes. Galaris checks access to the checkout before reading the file.
Repository instructions remain subject to the agent's permissions.

`@steer` followed by an instruction asks the SDK to interrupt the active turn.
The next turn handles the instruction in the same session. A branch from a
completed response starts an independent SDK session at that point when a native
transcript is available. Older responses without a native transcript use the copied
conversation history, bounded to the last 50 terminal submissions up to and
including the fork point.

### Qualifying the backend image

`make tests-embedded-harness-image` exercises the local image selected by
`EMBEDDED_HARNESS_IMAGE` and checks its embedded `EMBEDDED_HARNESS_REVISION`.
With `EMBEDDED_HARNESS_MODE=smoke`, it runs one work item with the real CLI and verifies
that the provider call is linked to its work item attempt. CI runs this scenario when the
harness, gateway, or relevant dependencies change.
Release qualification also runs this probe against the exact image in the bundle.
The probe uses isolated PostgreSQL and a simulated model provider. It checks physical
LLM calls for two concurrent Pydantic AI rounds during a work item harness change, then checks that
the work item uses its Claude Agent assignment. It also exercises Chat and work items for agents assigned
to Pydantic AI, Codex or DeepSeek Agent. By default the probe simulates the managed harness endpoints.
The test log includes the image identity, SDK and CLI versions, calls
reconciled with provider receipts, and the work items received by each managed harness.
The probe also submits an explicit `@work` request from Chat for each assignment. The
Work remains linked to its round, runs on the selected harness, and delivers one result
notification to the original room. The shared structured call that prepares the objective
is linked to the round. For an embedded Work, the execution call also identifies the work item
and its attempt.
The probe also sends a natural-language request for each assignment. It checks the
`work_run` call and receipt, Work dispatch and execution, and the result in Chat. It
exercises approval and denial in Chat and verifies the resumed attempts
and the effects of each decision.

To exercise Codex and DeepSeek Agent, supply their local Docker image IDs through
`EMBEDDED_HARNESS_CODEX_IMAGE` and `EMBEDDED_HARNESS_DSH_IMAGE`. The probe starts their
actual containers on the test network, calls the Galaris gateway, and records all three
image IDs. Each managed Work call is then matched with a synthetic provider receipt and
checked against the work item, its attempt, and its source round when present. The work items use
agents and assignments created for the test.

Set `EMBEDDED_HARNESS_LOAD_ROOMS=8` to run eight Claude work items and eight `@deep` sessions
concurrently with the simulated provider. The probe interrupts one additional session
during inference and checks that the provider disconnects and all Claude processes exit.
Choose between 2 and 24 completed work items and sessions per group. The report records wait
times until the first provider request, peak CLI process count and aggregate resident memory.
It also measures the time spent waiting for a CLI slot and for provider admission,
and reconciles calls with their receipts.

Release qualification always runs five work items and five Deep sessions with a four-process
limit and interrupts one additional session.

The probe sends `SIGKILL` to a backend worker while one turn is streaming from the
provider and another has committed its Messenger reply. A new worker starts on the same
isolated PostgreSQL database. It links the existing reply without another call for that turn,
then handles the follow-up. For the interrupted stream, the probe checks that the provider
disconnects, the CLI exits, and the provider slot is reclaimed when its reservation expires.
If the probe fails, it also retains the test instance's PostgreSQL log.

A separate `SIGKILL` kills the worker after `file_create` commits a document,
before Claude receives the tool result. The scheduler resumes the work item when its
lease expires. The probe checks that the new attempt finds the original document,
returns its receipt, and finishes the work item without a duplicate.

## Switching from an older Claude container

The old containerized Claude harness has been retired from the catalog. If an
agent still uses it, let its open work items finish, then select **Claude Agent** in
the agent record. Switching uses the standard process to remove the container
and revoke its token. Back up its workspace files before confirming the switch.
