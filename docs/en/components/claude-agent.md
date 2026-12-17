<p align="right"><a href="../../fr/components/claude-agent.md">Français</a> · <strong>English</strong></p>

# Claude Agent Harness

## Embedded Claude Agent

You can choose an external harness under **General → Harness** when creating an agent.
The default is **Internal harness + Claude Agent**.
Rig handles ordinary conversation rounds and simple model calls.
Claude Agent runs agentic work and `@deep` sessions with a compatible Anthropic model.
Each enabled external harness appears as a separate option.

Calls use the local Galaris gateway. Use the LLM log to find the work item attempt.
External MCP tools use the Service connections and function permissions for the work item. Approvals use the standard approval interface.
See the [execution flow](../architecture/flows/agent-execution.md).

In a Work item started by the agent’s owner, Console tools use the agent’s
active SSH connection. The SDK receives no SSH key. The server verifies each
approval and the command’s origin before sending input, reading output or
stopping a session. Another Work item cannot reuse its ID. These tools are
unavailable in `@deep` sessions.

### Conversation routing

Standard Chat and turn-based voice use Rig Core. `@deep` opens a direct session with
the agent’s harness, including Claude Agent. Audio-to-audio voice uses the selected
realtime provider. Earlier exchanges remain visible. A pending standard round without
recorded effects can run with Rig Core.

The SDK receives messages literally. It forwards Claude Code commands and file mentions
as text. The CLI model name is internal to the transport. The gateway calls the model
admitted by Galaris.

The gateway translates Anthropic requests to Chat Completions and applies the reasoning
and cache controls supported by the provider. It forwards text cache breakpoints for
Claude models through OpenRouter and reports available cache counters. Native Anthropic
extensions, including reasoning summaries, depend on the provider's transport.

### Resuming a Work

For a direct execution requested by the owner, a failure before any tool call
allows a new attempt with the same model and request limit. Earlier calls
still count. Reading a recorded final result does not call the model again.

Claude Agent receives validation errors that happen before a write. For
example, after a folder URI is rejected, it can submit the full draft again
with `document://`. Only the valid request may need user approval. The
approval shows the collection and title. A successful creation returns the
document URI.

A pending authorization pauses further model calls. If the worker stops
during a tool call or the harness changes, check the results recorded in the
Work before making a new request. An attempt with an uncertain effect cannot
restart automatically. A Claude receipt cannot be used to resume a Rig turn.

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

The former containerized Claude harness is retired. See the [upgrade behavior](../admin/README.md).
