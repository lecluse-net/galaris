# 0328 — Retire the containerized Claude harness

Status: Accepted

Claude Agent is supplied by the backend's embedded SDK. The agent selector uses
the names Pydantic AI, Claude Agent, DeepSeek Agent and Codex for the standard
harnesses. Hermes is an explicit opt-in on new installations. Other explicitly
configured harnesses keep their stored assignments and names.

Pydantic AI is the default harness for agents created through the form, API or AgentAdmin.
Embedded Claude Agent remains available as an explicit selection.
Existing assignments and the system-provisioned agent retain their harness. The per-agent
harness assignment applies to Tasks and
direct Deep sessions. New ordinary Chat and turn-based voice rounds use Pydantic AI.
Native realtime voice follows the selected voice provider. Pending ordinary rounds without
a checkpoint or effect move to Pydantic AI. Ordinary rounds with execution evidence keep
their input and checkpoint in their history. An admitted Claude Deep submission retains
its target through completion or authorization recovery when the assignment changes.
The declarative parameter dataset retires the two global Claude rollout settings.

The retired Claude provider is invisible to the catalogue and cannot provision a
runtime. Existing assignments remain readable and executable during the transition,
and DbAdmin retains them. After open tasks finish, switching to Claude Agent uses
the existing managed-runtime cleanup and token revocation. The original runtime
template remains available for isolated qualification.

The embedded transport submits literal prompts under a Claude model name understood
by the bundled CLI. The gateway binds this wire name to the admitted Galaris model
through the attempt credential. The authorization journal stays authoritative when
the optional SDK transcript is unavailable. Claude Deep sends each user input
literally, resumes the SDK transcript when available and starts a new native
session if the transcript is unavailable. Chat keeps the recorded exchanges.

The pinned SDK's public `SessionStore` mirrored a turn in isolation. Resuming in
a fresh workspace required a stable store key and a launcher that honored the
SDK's materialization directory. With both adjustments, the bundled CLI resumed
and sent the previous turn to the model. Keep the current transcript reader until
a storage adapter preserves workspace isolation, media filtering and retention.
