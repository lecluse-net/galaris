<p align="right"><a href="../../fr/dev/agent-admin.md">Français</a> · <strong>English</strong></p>

# Agent

The built-in **Agent** Service (`agent`) groups directory and administration tools. Every agent
starts with an active `usage` connection for `agent_list`, `agent_get`, `team_list`
and `team_members`. Administrative
commands require team or global scope delegated by a human in
**Configure → Services & connections → Connections**. The **Galaris** assistant proposed by
installation receives a global delegation when created. Later synchronization preserves
connection settings.

The `agent_list(offset=0, limit=50)` directory returns compact JSON: `items`
(ID, profile URI, code, name and job-title preview), `count`, `offset`, `limit`,
`has_more` and `next_offset`. Each page stays within 4,000 characters so every entry
survives ordinary history compaction. This budget can reduce the entry count below
`limit` (1 to 500): follow `next_offset` until it is null instead of inferring completion
from `count`. Read detailed profiles and their models with `agent_get`. Ordering follows
names then IDs; restart the inventory after concurrent creation, deletion or renaming.

Agent-specific results expose `agent_id` from the relevant profile, membership or
connection. Directory entries retain their `id` field. In `team_members`, human entries
carry `agent_id: null` and keep their user ID. Shared titles and groups also have
`agent_id: null`. `agent_get` returns JSON with `agent_id` and the detailed text in `profile`.

## Delegation and privileges

Every invocation checks the active connection and effective function permission, then the
caller’s active human manager’s current privileges. That manager determines the target scope;
`AGENT_MANAGE_ALL` extends it to every agent. No HTTP identity is required and an HTTP-selected
role never replaces this delegation.

| Operations | Manager privileges, in addition to connection/function authorization |
|---|---|
| All | `AGENT_EDIT` |
| Services and connections | `CONNECTION_EDIT` |
| Team and group reads | `TEAM_ACCESS` |
| Membership | `TEAM_ACCESS`, `TEAM_MEMBERS_EDIT` |
| Group creation/update/deletion | `TEAM_ACCESS`, `TEAM_EDIT`, `AGENT_MANAGE_ALL` |
| Title creation/update/deletion | `AGENT_MANAGE_ALL` |
| Manager changes | `AGENT_MANAGE_ALL` |
| Harness blockers | `WORK_EDIT` |

The caller cannot delete itself or change its own manager. System connections are protected.
Connections granting administrative capabilities are human-controlled: Agent cannot
grant itself rights, delegate Agent to another agent or enable another administrative
Service. Connection targets are resolved by the server. Revocation also blocks invocations on
an already mounted MCP server, whose discovery evaluates current rights.
[Decision 0148](../../../project/decisions/0148-agent-admin-delegation.md) defines this contract.

## Catalogue

| Domain | Functions |
|---|---|
| Agents | `agent_create`, `agent_update`, `agent_delete`, `agent_options` |
| Avatars | `agent_avatar_set`, `agent_avatar_delete`, `agent_avatar_generate` |
| Membership | `agent_team_list`, `agent_team_set` |
| Services | `agent_service_list` |
| Connections | `agent_connection_list`, `agent_connection_get`, `agent_connection_create`, `agent_connection_update`, `agent_connection_delete`, `agent_connection_params_set`, `agent_connection_param_delete`, `agent_connection_function_list`, `agent_connection_function_set` |
| Harnesses | `agent_harness_get`, `agent_harness_set`, `agent_harness_reset`, `agent_harness_status`, `agent_harness_action`, `agent_harness_logs`, `agent_harness_blockers` |
| Titles | `agent_title_list`, `agent_title_create`, `agent_title_update`, `agent_title_delete` |
| Shared groups | `agent_group_list`, `agent_group_create`, `agent_group_update`, `agent_group_delete` |

Lists default to `skip=0`, `limit=50`, with a maximum of 500. Creation explicitly requires
a manager and starts with the internal Harness. `agent_update` cannot change permanent codes
or Harnesses. Omitted and null values differ; editorial fields remain HTML. Responses describe
persisted effects and available URIs. MCP errors include an `error` object with `kind` and
a technical reference, without secrets.

Parameters use existing encrypted storage; reads mask secrets and distinguish local, inherited
and forced settings. Function permissions are local (`default`, `enabled`, `disabled`, `ask`) and
never change global rules. Each agent/Service pair has one connection. Group deletion detaches
legacy references and revokes associated access. Referenced titles cannot be deleted, including
those still used by archived agents.

Harnesses use existing selection, cleanup and blocker workflows. The HTTP endpoint
`GET /api/agents/drivers` exposes transport and availability. Agent creation accepts an
available embedded driver in `agent_driver`. For an existing agent, `PUT /api/harnesses/agents/{id}`
accepts `driver_code` for an embedded driver and `harness_id` for a catalog Harness.
The `agent_harness_reset` MCP tool accepts the `driver_code` of an available embedded harness.
Omitting it restores Pydantic AI.
Actions require support from
the current provider and runtime state. Results distinguish `completed`, `in_progress` and
`error`. Logs are limited to 5,000 lines, 2,000 characters per line and 200,000 characters total,
with credentials and paths redacted. Blocking work items have complete URIs; no Work-stop command
is provided.

## Generated portraits

Only `agent_avatar_generate` disappears when the caller’s effective image usage has no
image-output model with an active provider and the credentials required by its provider
profile. This local check does not verify credentials with the provider.
Inherited profiles qualify; chat and executor
models never serve as fallbacks. Discovery and invocation recheck availability even within
a retained session.

Portraits use the target’s first/last name, title gender and personality. HTML is read
as descriptive text and remains unchanged in storage. Optional instructions, limited to
4,000 characters, specify appearance, framing or atmosphere.
They also determine the style, including realistic human portraits; a non-human appearance
is never imposed. Regeneration through the Agent Service replaces the existing avatar on success. Before concluding that generation is unavailable, the agent
checks `services_list` and distinguishes the authorised catalogue from the current context.

In the agent profile, **Generate avatar** opens a dialog for optional instructions.
Generation starts only after submission in this dialog and uses the installation's default
LLM profile. Instructions remain after an error so they can be retried; cancelling before
submission does not call the provider.

`agent_avatar_generate` directly calls the service used by `image_generate`, waits for the
image and registers it. The result contains `status="success"`, `registered=true`, the
target URI. No Process or process job is created.
Before registration, delegation, manager, target profile and Agent modification timestamp are rechecked.
Provider errors, revoked rights and concurrent changes preserve the current state; the
function does not automatically resubmit generation.
DbAdmin purges obsolete `agent_admin:<agent>:avatar` definitions and their runs, jobs
and events, after settling any waiting work items.

`agent_avatar_set` materializes an authorized canonical URI through `app.file_share` into
a bounded temporary file, then cleans it up. Upload, URI and generation share actual
JPEG/PNG/GIF/WebP decoding, a 15 MiB byte limit and dimension limits (16 million pixels,
8,192 per side). Before each write, the Agent module applies EXIF orientation and converts
the image to optimized JPEG (quality 85), within 500 × 500 pixels, preserving proportions
without cropping or enlarging it. Transparency becomes a white background, animations use
their first frame and EXIF metadata is removed. HTTP POST, URI and generated portraits all
use this conversion. Every avatar write explicitly advances `agents.updated_at` using the
PostgreSQL clock, including identical uploads. This also detects replacement followed by
restoration within one transaction. Any intervening Agent update prevents pending portrait
publication; older snapshots without this timestamp are rejected too. UI readers use the
timestamp to load current portraits when reopened, without a dedicated revision column.
An older list load cannot remove a current portrait; its temporary URL is released.

## Verification

`back/app/agent/tests/test_agent_admin.py` covers CRUD without HTTP context, scope, connection
protections, the exact 34 functions, revocation and image availability on a mounted server,
and direct generation without Processes with failure outcomes. `e2e/specs/agent-admin.spec.mjs` exercises
the assembled API/UI with a synthetic provider: creation, generation, replacement, reopening
through Vue navigation without a full reload, renamed titles and refusal after revocation.
Persistence tests also exercise real URI materialization behind a synthetic provider boundary,
temporary cleanup and the Harness MCP journey with blocking work items.
These tests do not measure a real provider’s photographic quality.

Commands: `make tests ARGS='app/agent/tests app/connection/tests app/harnesses/tests app/services/tests app/image/tests app/process/tests core/team/tests'`,
`make tests-e2e ARGS='agent-admin.spec.mjs --project=chromium'`, `make typecheck`,
`make docs-prepare`, `make architecture-check`. DbAdmin removes the former avatar revision
column through `make sync-db` in development.

### Acceptance with a real provider

Acceptance was exercised in development on October 2, 2026 with authenticated OpenRouter
and `google/gemini-3.1-flash-image`, through the real HTTP MCP server and human responses
to the authorization API. Two fictional photographic portraits were generated and registered
in 10.797 s and 10.317 s, as 500 × 500 JPEGs without EXIF metadata.
The target's silver hair, glasses and green jacket are visible; its HTML fields are preserved,
and generation uses the caller's image model.
Replacement and reopening through Vue navigation were verified on desktop and mobile,
comparing the displayed portrait's digest with the registered JPEG's digest.

No provider call before approval or after denial, and no additional call
when replaying completed continuations. The fictional account was disabled, its agents archived
and its tokens revoked after acceptance. A `WebSocket closed without opened.` message occurs
during login; no API failure or browser error occurs during the portrait journey.
This acceptance qualifies the image provider behind MCP; it does not qualify the four Harness
SDKs against their own remote models and does not constitute deployment.

To repeat acceptance after a human configures the caller's image-use credentials:

1. Use an entirely fictional caller and target; enable Agent for the caller and check
   that generation is available.
2. Give the target a title and descriptive HTML profile distinct from the caller's, then
   request a photographic portrait through `agent_avatar_generate`.
3. Wait for the `registered=true` result; verify the caller's image model, the target's
   described traits and preservation of the target's HTML fields.
4. Inspect the portrait after UI navigation and reopening, then replace it with a second
   successful generation.
5. Do not automatically resubmit interrupted calls; publish only technical
   conclusions and aggregate measurements, without real profiles or individual captures.

Acceptance requires a usable photographic portrait persisted by an authenticated provider
and visible after reopening. Synthetic coverage of tracking, replacement, late conflicts
and revocation does not establish the provider's photographic quality.
