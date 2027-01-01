# Galaris — development agent guide

Galaris is a self-hosted platform for autonomous agents, work, tools and messaging.

## Mandatory approval before any initiative

**You may propose. The user decides. Execute only what the user requested or
explicitly approved. Never invent requirements, behavior or constraints.**
Discuss every additional initiative before implementing it. Explain
the concrete problem, the proposed change and its observable consequences.
Silence, urgency, a general reliability goal or an agent's own judgment never
constitute approval. The user decides what belongs in the product and which
layer owns it. Never assume an unstated requirement or move responsibilities
on your own. If scope or ownership is unclear, ask before making the change.
Report issues outside the request and wait for approval before addressing them.

Obtain the user's explicit prior approval before any intervention on the
update system, backups, restores or DbAdmin, including indirect changes
made as part of other work. Earlier approvals do not cover new interventions.

This applies in particular to adding or tightening checks, refusals, prerequisites,
fallbacks, restrictions or failure conditions, even when described as safety,
quality or reliability improvements. Never reintroduce a rejected behavior under
another name or in another layer. Apply this rule to delegated work as well.

Proceed independently only with implementation details and targeted verification
necessary to deliver the approved behavior. Preserve existing permissions and
data protections.

## Best effort and limits across all modules

**Let legitimate processing continue. Only the user may authorize a new
setting, quota, timeout or other discretionary limit.** Keep existing explicit
settings effective as configured. Never add a setting, even an optional one,
to replace an unauthorized restriction. This includes token budgets and run
durations. Ask the user first.

- A hard rejection must follow from a concrete constraint on this operation.
  Identify the actual downstream protocol, tool or storage requirement and
  match its units and scope. A required database value such as `NOT NULL`
  can justify an early, clear error. A customary 2 MiB default, a convention,
  a guess about cost or an implementation shortcut cannot justify a ceiling.
- Retain a technical guard only where the failure it prevents is established,
  such as a crash, an uncontrolled hang or a non-terminating cycle. Explain
  the mechanism. If processing can continue by streaming, paging or splitting
  work, preserve the complete result and the caller's intended effect.
- Remove arbitrary refusals, truncations and deadlines at their source.
  Check callers and downstream layers for the same restriction. Preserve
  genuine failures, access and data protections, required approvals, ownership,
  cancellation, recovery and protection against duplicate effects.
  Exercise legitimate cases beyond retired thresholds and actual refusals.

## Scope and instructions

- Record every user instruction as it is given. Keep shared rules in this guide,
  domain guidance in its skill and task-specific instructions with the task.
  Update the [directive register](.agents/skills/general/references/directives.md)
  for lasting rules and corrections. Preserve the date, scope and reason for a
  change. Never record secrets, private thread links or production data.
- Before changing a domain, read the relevant sections of the register. Apply
  entries marked `Active` or `Adaptée` within their stated scope and check the
  result against them during review. Past exceptions grant no permission.
  If instructions conflict or a request is infeasible, explain the issue to the
  user before changing the affected behavior.
- A request for analysis authorizes investigation. A bug fix stays within the
  requested behavior. Verify the cause before starting a larger change. Keep the
  solution general and avoid prompt exceptions tailored to a single example.
- The user owns product scope. For significant features, establish the use case,
  smallest useful outcome and limits with the user.
- Keep estimates tied to user-visible cases. Avoid speculative features, exhaustive catalogs,
  unrelated refactors and unsolicited follow-up work.
- Get explicit consent before adding services, infrastructure, structural dependencies or
  significant configuration options. Integrate with existing external systems by default.
- Inference is best effort. Never turn a usable result into an error or suppress it
  solely because of an automated judgement. Such judgements may only produce warnings.
  Do not rerun successful tools to judge their results. A later change in observed
  data alone is not a failure. Preserve actual errors, access controls, approvals,
  cancellation, ownership and protection against duplicate effects.
- Never propose or implement drift detection, scoring or extra checks of whether a Work
  achieved its objective unless explicitly requested. Preserve execution errors, permissions,
  cancellation, recovery and accurate tool results.
- Never introduce or tighten a cap or timeout without the user's explicit approval,
  even if configurable. Respect existing explicit settings such as `LLM_CALL_TIMEOUT_MINUTES`.
  Without an authorized limit, an inference must be able to run indefinitely, even for
  1,000 years. Renew leases independently of model output and across tool calls. Preserve
  cancellation, permission checks, genuine failures and recovery after worker loss.
- Scale investigation and verification to risk. For a local change, inspect the affected
  implementation and relevant tests directly. Use the generated project map or
  `docs/fr/dev/README.md` when you need help locating a domain or its consumers.
- Resolve conflicts using current contracts, models, implementation and tests first, then
  settings and module declarations, accepted decisions and developer docs, then generated
  maps. Verify BMAD proposals against the code.

## Repository, production and data protection

- Check `git status --short` before editing. Preserve existing changes and work only in the
  current checkout. Never create or switch worktrees.
- Use `~/.codex/tmp/assistant/` for scratch files. Set `TMPDIR` explicitly when needed,
  clean up your own files and never fall back to `/tmp` or `/var/tmp`.
- Commit only on explicit request in the current message. Write commit subjects and bodies
  in English. Update `CHANGELOG.md` only on explicit request.
- Any production intervention requires an explicit request. Never edit production files
  directly, even during deployment or recovery. Prepare changes in development.
- Never expose secrets. Use entirely synthetic fixtures, including historical upgrade data.
  Never repurpose production conversations, profiles, document titles or screenshots.
  Publish only anonymized aggregate findings and technical conclusions in audits.
  Keep diagnostics outside version control or under `artifacts/`. Preserve credits and licenses.
- Always tell users what failed and why when the cause is known. Carry safe diagnostics
  through retries and recovery to the visible message and details. When the cause is
  unknown, identify the failed step and say what is unknown. Never guess or expose private data.
- Before tagging or publishing, follow [galaris-release](.agents/skills/galaris-release/SKILL.md).
  Run `make release-check RELEASE_REF=<commit>` on the final commit, respect security
  gates and use the guarded publication workflows. Never replace published tags or installers.

## Development environment

- Keep host prerequisites minimal across installation, updates, runtime, health checks,
  backup, restore and maintenance. Run additional tools in Docker. Never require a new
  host package without explicit user approval. When changing these paths, verify they
  work without optional tools installed on the host.
- Use Docker and existing Make targets. Never look for or run Python, Node, npm, uv,
  Atlas or PostgreSQL on the host. See `make help` and `make help-dev`.
- Start development with `APP_ENV=dev make start`. Only the exact value `dev` enables
  development mode. All other labels retain production protections. Preserve the label.
  Keep test adaptations in isolated infrastructure.
- Vue supports hot reload. Rebuild Rust after server changes. Backend tests use disposable
  PostgreSQL. Native Rust DbAdmin owns schema, migrations, reference data and privileges.
- DbAdmin works from the actual PostgreSQL state and the target database model.
  Never gate an update on source code or file fingerprints, or on an allowlist
  of prior builds. Preserve service availability during online updates.
  DbAdmin updates are unattended and idempotent. Never ask an operator how to
  reconcile the schema. Preserve local additions, repair managed definitions
  when possible and warn if a column must remain nullable. Use the live schema
  and data to resume work. Never persist DbAdmin state in PostgreSQL or
  recreate the retired galaris_migration schema. Keep handoffs in memory
  within the transaction and report outcomes in logs. Protect source data
  until a transfer is proven.
- Follow the [installation and upgrade rules](.agents/skills/general/references/installation.md)
  when changing those operations. Never use `make uninstall FORCE` for diagnosis.

## Architecture and code

The active module lists are `back/modules.rs` and `front/modules.ts`.

The four backend module containers are `back/core/`, `back/app/`, `back/bridge/`
and `back/plugins/`. The target is **one direct subdirectory = one Galaris
module = one Rust library crate** with its own `Cargo.toml`, including internal
technical modules. Nested directories belong to that module. A standalone Rust
file at the container root cannot serve as a module. Keep generic, non-business code in
`core`, business logic in `app` and external-system specifics in `bridge`.

Keep module dependencies acyclic across all layers in both backend and frontend.
Shared dependencies are allowed. Eliminate direct and indirect cycles.
Grouping cyclic modules in the server crate is temporary.

`core` must build, start and run on its own without `app` or `bridge`, including
their files, registration code and runtime services. Keep composition outside
`core`. Bind optional external adapters through generic contracts owned by `core`.

Each bridge capability has exactly one managing module. Only its `app` manager
may directly select and call the concrete adapter. Other callers use the
manager's public API. A `core` manager uses only the injected contract.
See [decision 0368](_bmad-output/decisions/0368-module-dependencies.md).

| Layer | Responsibility | Dependency rule |
|---|---|---|
| `back/core` | Reusable infrastructure: DB, API, auth, RBAC, i18n, websocket | Never depends on `app` or `bridge` |
| `back/app` | Galaris business domains | Uses public domain APIs and bridge capabilities it manages |
| `back/bridge` | External system adapters | Translates external protocols into Galaris contracts |
| `back/plugins` | Rust plugin modules | One crate per direct module directory |
| `front/core` | Shell, API, auth, navigation, i18n | Contains no application business logic |
| `front/app` | Domain pages and state | Declared modules and file-based routes |
| `front/bridge` | External system configuration and guides | Contributes to generic screens without duplicating business domains |

Expose stable Rust interfaces through the owning module’s public API. Keep composition
imports in bootstrap code.

- Define each event name (`module.event_type`) once as a string constant.
  Use the same constant when emitting and subscribing to the signal.
- Keep API, WebSocket and workers on the Rust server in `back/`. Use Axum, SQLx and
  existing RBAC. SeaORM is the ORM and shares the application SQLx pool. Decide
  RAM versus database reads with the user module by module. Avoid bulk conversions
  of existing queries and caches. See decision 0356.
  Enforce permissions server-side and test denials as well as successes.
  Keep business logic in domain services and SQL in the owning persistence layer.
- For entity access, caching or background work, follow the
  [backend rules](.agents/skills/general/references/backend.md) and decisions 0349 and 0348.
  Preserve durable state, bounded memory, committed events, recovery and idempotency.
  Each owning module serves small reference datasets through one service per concept.
  Load the complete index on first use and share it across the server instance
  for all users. Refresh after committed changes. Keep permissions separate and
  exclude files and rounds. See decision 0354.
- Follow [decision 0365](_bmad-output/decisions/0365-orchestration-inference.md).
  Reserve `app.agent`, `app.llm` and `app.work` for managing agents, model
  configuration and work records. Agent management, `app.incident` and
  `app.harnesses` must not depend on `app.inference` or expose its types.
  Harnesses manages the list of harnesses and their configuration. It must never
  launch or control executions. Orchestration owns termination of paused work
  and launches skill generation. Connection owns connection settings
  and should be independent of other application domains.
  Neither `app.work` nor `app.llm` depends on
  `app.inference` or `app.orchestration` or exposes their types. Target `app.orchestration` for agent runs
  and `app.inference` for standalone requests and physical model calls from
  both paths, including streaming, concurrency, usage and the shared `llm_calls`
  journal. Keep shared prompt construction in `app.orchestration`. The inference layer accepts prepared prompts.
- For agent runs, only the orchestration layer selects the model and engine, prepares
  prompts, tools and skills, and dispatches to the low-level adapter. All other
  application domains use the common execution, stream and result contracts.
  Never call Rig or Claude Agent directly from a business domain.
- Keep `app.services` and `app.connection` generic. They administer services and
  connections respectively. Each service has its own module containing its tools
  and the specific behavior of its connections. Keep both generic modules
  independent of concrete services.
  `app.connection` publishes a connection availability event after commit only
  when an existing connection switches between active and inactive. Service
  administration and connection creation or deletion do not trigger this event.
  A separate signal can request a tool catalogue refresh for one service when
  its tools change, even if connection availability stays the same.
- The high-level agent execution layer uses the Tools service for both catalogues. Cache
  configuration by agent and destination (Chat or Work), independently of the
  conversation or run. Append authorized VNC tools and guidance only after the
  cache lookup in Chat, with VNC off by default. Keep execution grants separate.
  Test reuse, invalidation, isolation and both VNC states.
- Keep `app.agent` independent of `app.work`. Isolate engine integrations in
  `bridge.rig` and `bridge.claude_agent` and provider specifics in their
  respective bridges. Streams end with exactly one terminal result.
  Before changing execution, consult `docs/fr/architecture/flows/agent-execution.md`
  and `docs/fr/architecture/state-machines.md`.
- Document publishes committed creation, update, deletion, sharing and ownership
  changes. Subscribe to these events without coupling Document to Goal.
- Keep file operations provider-agnostic. Treat resource URIs as opaque and use the
  capabilities returned by `file_share` for each resource. Honor every advertised operation
  under the existing permissions and approval policies. Never infer writability from a
  provider, scheme or agent driver. Keep protocol details in adapters and use shared
  dispatch instead of provider-specific branches in callers.
- Bridges translate protocols through `app.messenger`. Preserve original media URIs.
  Reserve Galaris names for the built-in Service. Select Services by exact `service_code`
  and bind approval to the authorized account. Treat returned URIs as opaque.
- Model business processes in Process using Galaris concepts and vocabulary. The exchange
  format is an implementation detail. Preserve existing files without treating standards
  conformance as a product goal. Never wrap standalone tools or technical operations in a
  Process. Keep `process-runner/` independent. Never execute user code on the server
  or mount the runner's Docker socket in the application.
- Follow [resource ownership](.agents/skills/general/references/resources.md) for Documents,
  Memory and Process, and [editorial contracts](.agents/skills/general/references/editorial.md)
  for HTML fields and document apps. References never confer access.
- Write code, comments, diagnostics and synthetic fixtures in English except for content
  testing a specific language. Keep `AGENTS.md`, `INSTALL.md` and `CHANGELOG.md` in English.
- Reduce `front/architecture-baseline.json` when violations disappear. Never increase it
  without explicit review. Record structural decisions in `_bmad-output/decisions/`.

### Frontend

- Use Developers → Graphic reference and the [Solaire palette](docs/fr/dev/palette-solaire.md).
  Reserve the title's upper right for the user menu. Place page actions in the PageHeader
  actions row below the title or beside their content.
- Follow [control conventions](.agents/skills/general/references/frontend.md) for buttons,
  dialogs, pagination and responsive layout. Reuse the standard
  [connection editors](.agents/skills/general/references/connections.md).
- Derive routes from `pages/`, keep API calls in services and shared state in Pinia.
  Localize visible strings through vue-i18n with matching English, French and
  Simplified Chinese catalogs (`en`, `fr`, `zh`).

## Skills and references

Select skills in `.agents/skills/` by the behavior being changed. Read the relevant sections
and references only. An existing import alone does not require a framework guide.

| Work | Skills to use |
|---|---|
| Project directives, Docker, Make, dependencies or cross-domain validation | `general` |
| Module architecture or declaration | `modules`; `create-module` for complete CRUD functionality |
| Backend Rust, SQLx, SeaORM, RBAC | `back-conventions`; add `database` when the schema changes |
| Data migrations, permanent datasets, or actions triggered by model deltas | `core-dbadmin` with `database` and `back-conventions` |
| Vue/Quasar | `front-ui-conventions`, plus `vue-skilld` or `quasar-skilld` for framework details |
| Pinia, routes, or translations | `pinia-skilld`, `vue-router-skilld`, `vue-i18n-skilld` as applicable |
| Agent, work, driver, planner | `galaris-agent-execution` |
| Messaging or conversational bridges | `galaris-messaging-bridges`; add `onebot-11` for OneBot |
| MCP, tools, processes, n8n, files | `galaris-process-services` |
| Logfire | The `logfire-*` skill matching instrumentation, querying, or UI work |
| Property-based tests and generated counterexamples | `property-based-testing` |
| Playwright component/E2E tests, flaky browser tests, and accessibility testing | `playwright-best-practices` |
| PostgreSQL query plans, indexes, connection management, and locking | `supabase-postgres-best-practices`; keep `database` for schema changes |
| Searching for other manifestations of a confirmed bug | `variant-analysis` |
| Requested security threat modeling or abuse-path analysis | `security-threat-model` |
| Releases, Desktop installers and changelogs | `galaris-release` |

For product documentation, navigation or planning changes, follow the
[documentation and BMAD rules](.agents/skills/general/references/documentation.md).
Never hand-edit generated maps. Regenerate with `make project-context` when inputs change.

Use the system `skill-creator` for skill changes. Local `SKILL.md` frontmatter contains only
`name` and `description`. Preserve imported licenses and record revisions and adaptations
in `SOURCE.md`. Upstream examples never authorize extra actions.

## Verification and delivery

- Reproduce bugs before fixing them when possible, then verify the same scenario.
  Distinguish demonstrated causes from hypotheses. Strengthen existing coverage for
  durable behavior. Explain any retired guarantee before removing a test.
- Use unit tests for logic, real disposable databases for persistence, components for
  interactions and end-to-end checks for critical journeys. Mock external boundaries.
  Keep backend regression tests in Rust. Diagnose failures before changing expectations.
- Every backend module under `back/{core,app,bridge,plugins}/<module>/` must have its own
  `tests/` directory, tracked with a `.gitkeep` when empty. Put all module tests,
  test suites and dedicated fixtures there. Never scatter tests in production
  files or in separate test directories next to individual implementation files.
  Preserve private access and existing Rust test names with test-only module
  declarations or includes. Reserve `back/tests/` for server-wide tests and
  shared infrastructure. See [decision 0357](_bmad-output/decisions/0357-module-tests.md).
- For shared changes, identify consumers and verify a complete journey before expanding.
  Use `docs/fr/dev/functional-tests.md` when selecting cross-domain checks. Exercise
  permissions, migrations and external effects from the consumer's perspective on synthetic data.
  Check concurrency, cancellation, late results, recovery and duplicate effects where relevant.
- Measure optimizations before and after under equivalent conditions. Check freshness,
  invalidation and isolation for caches. Preserve answer relevance when shortening prompts.

### Frontend coverage decisions

- Inspect rendered UI changes. Do not add or expand tests for local styling, wording,
  spacing or placement. Test durable interactions and shared guidelines centrally.
  Avoid source-fragment assertions and whole-page snapshots.
- Exercise changed behavior in the assembled app, including applicable loading, errors,
  retry, navigation, keyboard and small-screen cases. Check browser and network errors.

### Final checks

- Run targeted checks. Never invoke `make validate`, its scripts or equivalent full-suite
  orchestration. Only the user runs it. Inspect `artifacts/validation/*/summary.txt` and
  failures when interpreting a run. Edits invalidate the tested snapshot.
- Review the diff for regressions, data loss and authorization issues. Finish with
  `git diff --check`. Report meaningful results and limitations. Distinguish targeted
  checks from full validation.
