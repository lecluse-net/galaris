# Galaris — development agent guide

Galaris is a self-hosted platform that orchestrates autonomous AI agents, their work_items,
tools, goals, workspaces, and messaging channels. This file is the lasting entry point
for any agent modifying the repository.

## Sources and initial inspection

When sources disagree, use this order of authority:

1. Contracts, models, implementation, and tests in the repository.
2. `.env.example`, `back/core/settings.rs`, and module declarations.
3. `docs/fr/dev/README.md` and accepted decisions in `_bmad-output/decisions/`.
4. `docs/fr/architecture/generated/project-map.md`, regenerated from the code.
5. The [Galaris initiative](_bmad-output/initiative-galaris/initiative-galaris.md) and
   its BMAD tickets describe proposed work. Check delivery against the code and tests.

Before any work:

- Read `git status --short` and preserve unrelated changes.
- Consult the generated project map, then the contracts and tests for the relevant domain.
- Use `rg` or `rg --files` to locate the actual implementation surfaces.
- Verify assumptions against the code: a plan or historical example is not authoritative.

## Authorization and data protection

### Product decisions and autonomy

- The user owns product scope. Apply this boundary throughout discovery, BMAD,
  planning, implementation and review. Only the user can expand the requested scope.
- Run routine commands within the requested scope without asking for confirmation.
- For a significant new feature, briefly state the concrete use case, smallest
  useful outcome, scale and exclusions. If these are unclear, ask one focused
  question and wait before making the affected decision. Respect scope already
  agreed. Implement routine fixes and technical details autonomously.
- Treat estimates as scope guidance. Count what users actually see. Prefer a
  curated set of useful cases. Only build exhaustive catalogs, placeholders
  for future capabilities or optional features on explicit request.
- Get explicit consent before adding services, infrastructure, structural
  dependencies or significant configuration options. Integration assumes an
  existing external system. Expose the requested interface and document how to
  connect it. Installing a monitoring stack requires a separate request.
- If the agreed scope would grow materially, stop that extension and explain
  the tradeoff. Continue independent work within scope. Do not turn optional
  ideas into follow-up work or unsolicited recommendations.
- Unless explicitly requested, never propose or implement drift detection,
  scoring or additional checks to judge whether a Work achieved its objective.
  Preserve execution errors, permissions, cancellation, recovery and accurate
  reporting of tool results.

### Repository and production access

- Never create a commit without an explicit user request in the current message;
  earlier authorization does not cover subsequent changes.
- Write all new commit messages exclusively in English, including both subject and body,
  to make international contributions easier.

NEVER edit files directly on the production server, even for an urgent fix, diagnosis,
or recovery. Prepare all changes in the development repository. Any production
intervention requires an explicit user request; a request to fix an issue or documentation
of production commands does not grant that permission. A deployment request does not
authorize direct file edits on the server.

- Test fixtures intended for the repository must be entirely synthetic. Do not copy production
  conversations, profiles, document titles, or screenshots and merely change their names.
  Public audits retain aggregate measurements and technical conclusions; remove individual
  data, real identifiers, captured commands, and installation-specific paths. Local diagnostics
  write outside the source tree or under `artifacts/`, never into a versioned file. Preserve
  credits and copyrights.

## Repository skills

Codex skills are versioned in `.agents/skills/`. Read the applicable `SKILL.md` in full
before acting, then load only the references you need.

| Work | Skills to use |
|---|---|
| Any modification | `general` |
| Module architecture or declaration | `modules`; `create-module` for complete CRUD functionality |
| Backend Rust, SQLx, RBAC | `back-conventions`; add `database` when the schema changes |
| Data migrations, permanent datasets, or actions triggered by model deltas | `core-dbadmin` with `database` and `back-conventions` |
| Vue/Quasar | `front-ui-conventions`, `vue-skilld`, `quasar-skilld` |
| Pinia, routes, or translations | `pinia-skilld`, `vue-router-skilld`, `vue-i18n-skilld` depending on imports |
| Agent, work, driver, planner | `galaris-agent-execution` |
| Messaging or conversational bridges | `galaris-messaging-bridges`; add `onebot-11` for OneBot |
| MCP, tools, processes, n8n, files | `galaris-process-services` |
| Logfire | The `logfire-*` skill matching instrumentation, querying, or UI work |
| Property-based tests and generated counterexamples | `property-based-testing` |
| Playwright component/E2E tests, flaky browser tests, and accessibility testing | `playwright-best-practices` |
| PostgreSQL query plans, indexes, connection management, and locking | `supabase-postgres-best-practices`; keep `database` for schema changes |
| Searching for other manifestations of a confirmed bug | `variant-analysis` |
| Requested security threat modeling or abuse-path analysis | `security-threat-model` |

Use the system `skill-creator` skill to create or evolve a skill; do not duplicate that skill
in the repository. A local skill contains at least `SKILL.md`, with only `name` and
`description` in its frontmatter. Add `agents/openai.yaml` when discovery in the UI warrants
an explicit label or prompt.

Imported skills retain their upstream licenses and record their source revision and local
adaptations in `SOURCE.md`. Review updates against that revision and preserve Galaris integration
rules; upstream examples do not override this guide or authorize additional actions.

## Engineering workflow

Apply this workflow in proportion to the changed contract and its risks. Keep evidence concise;
a small change does not require a separate planning document.

### Define success and establish the cause

- Start from business behavior: first state an observable guarantee, then choose the most direct
  verification. Add automated coverage for durable contracts, not every UI adjustment. Consult
  the catalog in `docs/fr/dev/functional-tests.md`.
- For a significant change, organize the work around independently verifiable user or operator
  journeys. Before coding, identify the outcome, the domain that owns it, and how to verify
  both the change and the existing behavior that consumers rely on. Follow each journey
  through its normal entry point to the observable result.
- Distinguish facts supported by code or observations from hypotheses and unknowns. Check the
  assumption most likely to invalidate the proposed solution before building on it.
- For a bug, reproduce the defect before fixing it, then verify the same scenario after the
  correction. If reproduction is unavailable, state the diagnostic limits and the remaining
  uncertainty; do not present a plausible cause as proven.

### Bound the change and preserve consumers

- Work in the current checkout. Never create or switch to a separate Git worktree for a
  work. Keep each change scoped and preserve existing edits.
- When several outcomes are in scope, verify each in turn.
  If one is blocked, record the next observable outcome and the specific
  missing evidence in the existing plan, PR, or handoff so another session can resume it.
- For an optimization or cross-cutting fix (API, lazy loading, cache, session, shared component),
  inventory its consumers and write down the guarantees to preserve before generalizing the
  change. Verify one complete user journey first, then expand by groups of consumers. Cover
  opening, reopening, existing data, errors, late responses, and context changes where relevant.
- Keep stabilization fixes narrowly scoped: separate related refactors. A passing targeted suite
  does not prove complete functional validation of a cross-cutting change.
- Justify new abstractions, dependencies, and configuration by a concrete need. Prefer existing
  public contracts and the simplest implementation that preserves the required behavior.
- Reuse the standard configuration and connection-parameter editors. Protocols reference those
  parameters; account credentials and account-specific choices belong to connections. Do not
  invent separate read-only parameter lists, parallel editors, special save flows, or provider-specific
  exceptions when the existing mechanism covers the request. During UI iteration, implement
  the requested adjustment without introducing additional product or architecture decisions.
  Create connection parameters only on explicit user action. Reuse generic names such as
  `email`, `login`, `password`, `token`, and `user_id`; never prefix proposed names with a
  protocol name. A single standard parameter may be referenced by multiple fields or protocols.
  OneBot's fixed `settings` and `param_map` mappings are the reference pattern.

### Check failure behavior and performance

- Before comparing candidate changes in an experiment, state the decision the result will
  inform, the improvement sought over the baseline, and the behavior to preserve. Identify
  what evidence would justify adopting the candidate, revising it, or ending the trial.
- For asynchronous work, consider duplicate calls, concurrent updates, out-of-order or late
  responses, cancellation, interruption, and recovery. Verify applicable guarantees for work_items,
  streams, callbacks, and caches, including idempotency and immutable terminal states.
- Before claiming an optimization, compare relevant measurements before and after under the
  same conditions: latency, query counts, transferred data, or resource consumption. Verify
  cache freshness, invalidation, and isolation between users and contexts as well as speed.
- For UI behavior changes, exercise the affected journey in the assembled application: loading,
  empty and existing data, errors, retry, navigation, and reopening as applicable. Include
  keyboard use and small viewports when affected; inspect browser errors and failed requests.
- After implementation, review the diff again specifically for failure modes: data loss,
  unauthorized access, stuck states, unbounded resource growth, and regressions in consumers.
  Resolve findings and rerun the affected checks before reporting completion.
- Critical installation and update operations must retain failure evidence independently of
  the application and external telemetry: stage, command identity, exit status, original cause,
  and code locations. Redact secrets before persistence; never discard stderr as a substitute
  for redaction. Preserve primary failures when rollback or cleanup also fails, report diagnostic
  storage failures explicitly, and test these guarantees with injected failures. Qualify external
  CLI contracts against the real executable as well as their test doubles.

## Environment and commands

`APP_ENV` is a free-form label that defaults to `prod`. The only derived application mode
is `is_dev = (APP_ENV == "dev")`: only the exact value `dev` enables development mode.
Any other value (`prod`, `pp`, `test`, `demo`, unknown, or empty) applies production behavior
and protections. Preserve the `APP_ENV` label for future environment-specific branding.
Automated test adaptations belong in their isolated infrastructure; `APP_ENV=test` does
not disable any application protection.

Development is fully containerized. Do not look for or run Python, Node, npm, uv, Atlas,
or PostgreSQL on the host.

```bash
APP_ENV=dev make start
make help                   # Application commands
make help-dev               # Development, tests and release commands
make health                 # Readiness through the active frontend or gateway
make log SERVICE=back
make tests                  # Server probes with disposable PostgreSQL
make tests-rust-agent       # Rust agent and Chat workflows
make tests-process-python   # Rust BPMN, TLS test peer and disposable Python images
make typecheck
make architecture-check
make project-context        # Regenerate the deterministic project map
make project-context-check  # Check that it still matches the code
make docs-prepare           # Regenerate maps and check the FR/EN documentation corpus
make docs-update            # Dev: preparation + active corpus check + text index
make sync-db                # Dev only: DbAdmin schema/datasets, without restarting
make update                 # Source build and online handover in every APP_ENV
make update RELEASE_DIR=... # Online handover with qualified immutable images
make save                   # DB and data archive, excluding data/files (separate rsync)
make restore FILE=...       # Verified offline restore; keep services stopped afterward
```

- Use `make` targets whenever they exist.
- The frontend supports hot reload. Changes to the Rust server require a rebuild.
- Backend tests use an ephemeral PostgreSQL database.
- Native Rust DbAdmin owns the `public` schema, migration actions, reference datasets and
  privileges. Preserve historical data and test upgrades using synthetic historical data and previous Rust releases.
  In development, `make sync-db` calls the Rust server. On a running site, `make update`
  verifies compatibility and switches traffic online or refuses the change. Only an
  already stopped installation runs native convergence. New installations include
  the gateway from the first start. There is no deployment mode selector.
- `make uninstall FORCE` deletes volumes and is never a routine diagnostic step.

The installed server is Rust, Axum and SQLx in `back/`, with embedded PostgreSQL 19 or
external PostgreSQL 17, 18 or 19, all with pgvector. The frontend uses Vue 3, Quasar 2, Pinia 4, Vue Router 5, vue-i18n 11 and
TypeScript. Docker Compose runs `back` as the sole API, WebSocket and
background worker service. Keep all deployed routes on this server.

Keep backend changes and regression tests in Rust. Upgrade and browser checks use
the current sources or pinned Rust images and disposable databases.

## Repository architecture

The active module lists are `back/modules.rs` and `front/modules.ts`.

| Layer | Responsibility | Dependency rule |
|---|---|---|
| `back/core` | Reusable infrastructure: DB, API, auth, RBAC, i18n, websocket | Never depends on `app` or `bridge` |
| `back/app` | Galaris business domains | Consumes other domains' public interfaces |
| `back/bridge` | External system adapters | Translates external protocols into Galaris contracts |
| `front/core` | Shell, API, auth, navigation, i18n | Contains no application business logic |
| `front/app` | Domain pages and state | Declared modules and file-based routes |
| `front/bridge` | External system configuration and guides | Contributes to generic screens without duplicating business domains |

Expose stable Rust interfaces through the owning module’s public API. Keep composition
imports in bootstrap code.

### Backend entity access and memory

Follow [decision 0349](_bmad-output/decisions/0349-domain-entity-stores.md).
Each domain supplies its entities through one low-level service facade. Reuse it across
HTTP, workers, tools and bridges. Keep SQL in the owning domain's persistence layer.
High-level code should rarely need SQL, even for searches over large collections.

- Cache small, bounded reference data and configuration in shared Rust memory by
  default. Load on first use, support forced reload and coalesce concurrent misses.
  Avoid catalogue preloads at startup and duplicate copies per user or session.
- Keep compact state and control signals for active executions independently of browser
  sessions. Persist durable transitions, recover on restart and release finished entries.
- Bound both entry count and retained bytes. Keep document, memory item and file lists,
  large payloads, histories and plaintext secrets out of shared stores.
- Publish only committed changes. Invalidate across instances and on listener recovery.
  Preserve transaction-local reads, authorization, revocation, lease checks and isolation.
  Never let a late load restore an obsolete value.
- During migration review every file and consumer of each module. Record cache scope,
  exclusions, bounds and before/after query counts in the
  [backend inventory](_bmad-output/audits/optimisation-generalisee/facades-backend.md).

### Waiting, signals and restart

Follow [decision 0348](_bmad-output/decisions/0348-worker-wakeups.md) for all background
work. Preserve existing behavior through interruptions, including Work and Process controls,
callbacks, stream replay and resumptions after a server crash.

- Persist state changes and wake conditions. Publish committed events to the shared
  listener. Subscribe before discovery, coalesce bursts and wake the affected jobs
  by identity. Sleep until a signal or the next real deadline.
- Reserve polling for a demonstrated need. Document what cannot emit a signal, the
  recovery bound, the cadence and when polling stops. Never scan an idle queue in a
  tight loop. A retry or lease deadline can use a timer without a periodic SQL query.
- Reconstruct pending work from durable state at startup and after a missed signal,
  listener reconnection or queue overflow. Recheck ownership, permissions and revision
  before acting. Replays must preserve terminal states and avoid duplicate effects.
- Exercise restart, lost and duplicate events, cancellation, pause and resume as applicable.
  Measure idle and active database calls. A lower query count must preserve recovery.

### Resource domain boundaries

Documents are typed resources owned by `app.document`: `app.document.text` supplies
editorial HTML and `app.document.data` supplies JSON. Identity, metadata, sharing,
classification and revisions are common. Text is stored in `documents.content`;
binary content references an immutable `core.storage` file retained by its revisions.
The former `app.dataset` package and `data://` URI remain compatibility surfaces.
Personal memories belong to one agent in `app.memory` and cannot be shared. A native
graph reference may point to an authorized Document, but never owns its content or permissions.
Native Process definitions are BPMN stored directly in `process_definitions.bpmn_xml`,
with Process-owned history and grants. Never persist a Process definition as a Document
or add its executable editor to the Documents library. Data documents belong in that
library alongside Text documents. A Text document may reference Data values or attach a
Data URI with independent rights; a reference never grants access. Legacy transfer adapters are
migration mechanisms, never a template for new consumers. Cover these boundaries with
persistence and API tests whenever resource creation, storage or listing changes.

### Agent execution

- `app.agent` is the single facade and contract: drivers, registry, dispatcher, planner,
  model resolution, streaming, and result application.
- The Rust server uses Rig and Claude Agent.
- `app.work` owns persistence, transitions, leases, attempts, and the scheduler. It provides
  a port to `app.agent`; `app.agent` never imports `app.work`.
- `app.harnesses` selects independently operated OpenAI Messages endpoints; execution still goes through the
  agent facade.
- A stream produces zero or more message events, followed by exactly one terminal result,
  with no events after that result.

Read `docs/fr/architecture/flows/agent-execution.md`,
`docs/fr/architecture/state-machines.md`, and the `galaris-agent-execution` skill before
modifying this critical path.

### Messaging and media

`app.messenger` is the canonical model for conversations, messages, capabilities, the inbound
journal, and dispatch. Matrix, Nextcloud Talk, OneBot, Telegram, and WhatsApp are bridges:
they convert their protocol, then call the canonical facade. Do not reimplement the work item
workflow inside a bridge.

Incoming files and media retain the URI of the Service that received them. A runtime receives
only a bounded temporary materialization when a library requires bytes; that temporary
materialization is neither durable nor addressable by the agent. Consult the
`galaris-messaging-bridges` skill and the `messaging.md` and `media-resources.md` flows.

### Services and processes

Reserve `galaris` / `Galaris` exclusively for the built-in Galaris Service. No other Service
code or label may contain that name, regardless of case or Unicode compatibility forms.
Use service or domain names, such as `service` / `Services` and `lab` / `Lab`.

Agent-facing tools select a configured Service by its exact `service_code`. Publish the code in
discovery, examples, prompts and skills. Scope account resolution to the authorized agent and
use `account_email` to distinguish mailboxes at the same provider. Bind approval and execution
to the resolved account. Treat returned resource URIs as opaque.

MCP tools, connections, and files use the contracts of `app.services`, `app.mcp`,
`app.connection`, and `app.file_share`. Business workflows use `app.process`: external
workflows can execute through the n8n bridge, and the native engine executes BPMN processes. See
`docs/fr/dev/native-processes.md` for its supported executable profile and remaining limits.

Keep `process-runner/` independent. It owns disposable Python execution for
Process activities and Monty calculations. Rust persists the workflow and
communicates over authenticated HTTPS. Never run user code in the server
or mount the runner's Docker socket in the application.

Never create a process definition, run, or engine adapter to wrap a standalone function,
MCP tool, or technical operation. Duration, callbacks, retries, and durable tracking do
not make an operation a business workflow; its owning domain retains that state.
Callbacks and process transitions must be idempotent, and terminal states must be
immutable. Consult the `galaris-process-services` skill.

## Code conventions

Use English throughout the codebase for identifiers, file names, domain terms,
comments, diagnostics, test names, and synthetic fixtures. Keep localized UI text
in the translation catalogs. Tests that exercise a specific language may use
that language for the content under test.

### Backend

- Use Axum, SQLx and the existing Rust domain interfaces. Keep PostgreSQL changes
  in the owning Rust module and exercise persistence with disposable PostgreSQL.
- A primary key is either an auto-incrementing integer or a UUID. A column whose name ends
  in `_id` is exclusively a real foreign key to another table's primary key, with the same
  type. Identifiers provided by an external system use an explicit name such as `external_id`,
  and never the `_id` suffix on a table that does not carry them as its primary key.
- Business logic belongs in domain functions/services; routers validate, authorize,
  and delegate.
- Protect endpoints with the existing RBAC mechanism and test denials as well as successes.
- Use `tracing` for the Rust server.

### Frontend

- Reserve the upper-right corner of every page title area for the signed-in user menu.
  Place page action buttons in a separate row below the title or next to the content they
  act on. Use the shared PageHeader actions slot for the row below the title.
- For every UI change or new screen, use **Developers → Graphic reference**
  (`/graphic-reference`, available in development) as the visual reference. Reuse its real
  components and patterns rather than copying an inconsistent neighboring page. Follow the
  `front-ui-conventions` skill for reference inspection and rendered verification.
- The **Solaire** palette is the mandatory color reference throughout the application:
  [values and usage rules](docs/fr/dev/palette-solaire.md). Use its 11 accents and their exact
  light/dark backgrounds for icons, components, states, and charts. Do not use historical
  colors or approximate Quasar shades as a reference, or reintroduce discarded colors.
  Any palette change must be reflected in this shared reference.
- Keep components and pages focused; place API calls in services and shared state in Pinia.
- Place table row actions in the rightmost column as flat, borderless icon buttons with
  accessible labels. When a row opens an editor, keep its edit icon usable with the keyboard.
- Use a single native Quasar `QBtn` style for standard action buttons. Use the default
  filled style with its subtle shadow and a clearly visible edge. Vary only `color` to suit
  the action, including `negative` for delete. Omit `outline`, `flat`, and `unelevated` on
  these buttons. Card-level actions, such as those on agent and service cards, may use the
  lighter `flat`, borderless style. Icon-only controls, including table row actions, retain
  `flat`, no border, and an accessible label. Use `negative` for icon-only delete actions.
  Do not recreate button styling with custom CSS or HTML buttons.
- Routes are derived from `pages/`; do not maintain a second route table.
- `mobile` mode means exclusively a viewport width below 1024 CSS px (`$q.screen.lt.md`);
  `desktop` mode starts at 1024 px, regardless of orientation or device type.
- Every visible string goes through vue-i18n. English and French catalogs must retain
  matching keys, types, and parameters.
- Enforce privileges in navigation and in the API; hiding a button never replaces backend
  authorization.
- Every modal must close when its backdrop is clicked. Never use `persistent`,
  `no-backdrop-dismiss`, or an equivalent option on a Quasar dialog.
- Open a modal over the page or dialog that triggered it. Keep the underlying view and its
  state mounted so dismissing the modal returns the user to the same context.
- Every modal with buttons at the bottom must group them in a single standard footer.
  Use `<q-card-actions align="right" class="galaris-dialog-actions">` below and outside
  the scrollable `galaris-dialog-body`. Place Cancel before the primary action when both
  are present. Use the shared New event footer spacing shown in the Graphic reference
  and leave footer margins and padding to the shared stylesheet.
- Use a real dialog for every confirmation. Use the shared confirmation dialog or mark a
  custom `q-dialog` with `data-confirmation` and its single primary `q-btn` with
  `data-autofocus`. Focus that action when the dialog opens, including for destructive
  actions. Preserve required input and validation when an action is initially unavailable.
  Enter activates the focused action and Escape dismisses the dialog.
- Every paginated list defaults to 50 items and offers exactly `[10, 20, 50, 100, 500]`.
  For server-side pagination, the API contract must accept 500 items.

## Tests and validation

### Test quality

- A test must survive code reorganization that preserves its guarantee. Do not freeze a width,
  color, button order, or the presence of a source fragment to immortalize an old presentation
  request. Test usable actions, preserved content, permissions, and durable effects. A dimension
  is a valid assertion only when it represents a functional contract, such as no clipped content
  when printing.
- Use unit tests for pure rules, integration tests with real services/DB for workflows, real
  components for interactions, and a few E2E tests for the assembled system. Replace external
  boundaries, not internal services in the tested workflow.
- Before adding a test, look for existing coverage of the guarantee. Strengthen or parameterize
  a relevant scenario instead of duplicating it. Before deleting a test, document where its
  guarantee is covered or which incidental constraint is being dropped. Do not create one test
  per function or module.
- A failing test requires diagnosis: fix the product if the guarantee is broken; change the
  expectation only when the contract change is intentional and documented.
- Add tests at the level of the changed contract: unit tests for logic, DB integration tests
  for persistence, AST tests for architecture boundaries.
- Check that a test would detect the behavior it claims to protect. For a regression, its
  failure before the fix and success afterward provide that evidence; avoid assertions that
  merely mirror implementation details or mocks that hide the failure being tested.

### Frontend coverage decisions

- Do not add or expand automated tests for local presentation adjustments: button shape,
  spacing, color, icon, wording, placement, or visual grouping. Inspect the rendered result
  and run relevant existing checks. A quick request does not automatically require a test;
  its effect on a durable contract determines the need.
- During the first iterations of a new page, keep layout exploration and feedback out of
  permanent assertions. Test established behavior as it is implemented: permissions,
  validation, saving, data preservation, error recovery, and asynchronous state. Do not
  postpone these protections until the design is finished.
- Automate documented application-wide guidelines centrally. Modal dismissal and accessible
  closing, shared header conventions, pagination defaults, i18n parity, and the mobile/desktop
  boundary are reusable contracts, even when a guideline includes presentation. Prefer a
  shared component test or a repository-wide lint/AST check for structural rules; exercise
  actual interactions in component/browser tests. Reuse or parameterize coverage instead of
  adding one test per page, modal, or adjustment. Add consumer coverage only for distinct risks.
- Use unit tests for durable logic and state; do not read Vue/CSS source fragments or snapshot
  an entire page to lock in an intermediate design. A central structural check may enforce a
  documented shared convention, but it does not prove runtime behavior.
- Before adding coverage, name the durable failure it detects and check existing coverage.
  If only a local aesthetic preference would fail, use visual inspection. When revisiting
  existing tests, remove incidental presentation assertions or consolidate duplicates while
  recording the retired constraint and preserving functional and shared-guideline coverage.

### Validation scope

- Select targeted checks by the contract affected, including journeys in consuming domains.
  Use the `general` skill to locate existing coverage. Check which relevant jobs actually ran
  when using CI as evidence. Do not repeatedly rerun broad suites during stabilization.
- `make validate` is reserved exclusively for the user. Agents must never invoke it, invoke
  its scripts directly, or reproduce its full-suite orchestration through other commands.
  When the user runs it, it tests an isolated snapshot including uncommitted changes. Any
  subsequent edit invalidates validation of the current code. Read
  `artifacts/validation/*/summary.txt` and the failures; do not treat a partial run as complete
  validation. The command neither commits nor deploys.
- Finish with `git diff --check` and review the diff without overwriting others' changes.

## Documentation and delivery

### Documentation maintenance

- Write the root `AGENTS.md`, `INSTALL.md`, and `CHANGELOG.md` files exclusively in English.
- Follow [Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html) for releases:
  `MAJOR.MINOR.PATCH`. Use patch increments for compatible fixes, minor increments for
  compatible additions, and major increments for incompatible public API changes once stable.
  Versions `0.x.y` denote initial development with an unstable public API. Server release tags
  use the version without a `v` prefix, for example `0.1.0`, `0.2.0`, and `0.3.0`.
  Never move or replace a published tag. Preserve historical `0.1` and `0.2` tags as
  compatibility aliases of `0.1.0` and `0.2.0`.
- Version the Galaris Desktop installers independently of server releases. For every new
  binary release, increment Desktop SemVer from the last published Desktop release and
  keep `desktop/package.json` and both root version fields in `desktop/package-lock.json`
  in sync. Use the same version for the `desktop-X.Y.Z` tag, all installers and update
  metadata. A server release or local test build does not require a Desktop version bump.
  Never replace published installers or mark Desktop as the repository's latest release.
- Before creating or pushing a release tag, run `make release-check RELEASE_REF=<commit>`
  on the final committed source. It requires a successful Security workflow for that
  exact commit and a fresh source scan. Missing, failed, cancelled or pending security
  evidence blocks publication; report the blocking result before publishing. HIGH/CRITICAL
  vulnerabilities (including unfixed ones), detected secrets and SAST errors block release.
  Functional Quality results are reported separately and do not gate source publication.
  Automatic Quality runs quick checks; complete functional suites require explicit opt-in.
  Never describe an unrun, interrupted or failing functional suite as passing. Publish
  GitHub Releases through the guarded workflow for each product (`Publish release` or
  `Publish desktop`) rather than bypassing it in the UI.
- Update `CHANGELOG.md` only when the user explicitly requests it, normally before each
  publication. Do not update it incrementally during feature work, fixes, or routine
  documentation changes. On request, review the full range since the previous release and
  curate a coherent English description of notable user- and administrator-facing effects;
  omit cosmetic adjustments and internal maintenance. Follow
  [Keep a Changelog](https://keepachangelog.com/en/1.1.0/): newest version first, linked
  version headings, actual publication dates in `YYYY-MM-DD`, and applicable `Added`,
  `Changed`, `Deprecated`, `Removed`, `Fixed`, and `Security` sections. Keep prepared future
  changes under `Unreleased` until publication. Describe incompatibilities and required
  upgrade actions without copying the Git log.
- Regenerate `docs/fr/architecture/generated/` and `docs/en/architecture/generated/` with
  `make project-context`; do not edit their files by hand.
- After documentation or navigation changes, update the FR/EN user journeys and run
  `make docs-prepare` in development before committing and validation. Commit generated maps
  with their source changes. Use `make docs-update` to propagate these sources to shared search
  in development. In every environment, `make update` consumes prepared documentation without
  regenerating it or running static documentation checks. After startup, it refreshes the active
  backend's index and checks the result before reporting success; do not bypass indexing failures
  by copying files into a container or changing agent permissions.
- Reduce `front/architecture-baseline.json` when a dependency,
  private import, or cycle disappears. Never increase the baseline without explicit review.
- Add or update a decision in `_bmad-output/decisions/` when a structural choice changes.
- Keep project planning in [BMAD](_bmad-output/README.md). Maintain the initiative's
  epic breakdown in `tickets/tickets.toml`, independent proposals in `_bmad-output/backlog/`
  and deferred findings in `_bmad-output/deferred-work.md`. Update each ticket's own status.
  Link published proposals from the initiative once. Set `documentation: true` in the
  frontmatter only for material intended for the product documentation corpus.
- Keep audits in `_bmad-output/audits/`. Use `_bmad-output/regressions.json` as the sole
  regression registry, including when a skill refers to the previous location.

### Evidence in the handoff

- For changes to permissions, migrations, or external effects, replay the original request
  from the affected consumer's perspective on synthetic data. When an independent review
  is available, give the reviewer the expected outcome and the revision or working-tree
  snapshot exercised. Identify who performed the check and what they observed.
- Distinguish what was implemented, what automated checks verified, and what was exercised in
  the application. Support important claims with the relevant result or measurement; do not
  equate a passing targeted test with complete system validation.
- Report checks not run, blocked checks, and remaining uncertainty explicitly. Describe the
  observable outcome, the scope of the change, and material limitations without claiming more
  than the evidence establishes.

## Continuous improvement

- After a regression or recurring mistake, identify both its technical cause and why the
  development or validation process missed it. Strengthen the relevant existing test,
  automated check, or skill to prevent recurrence; retain only synthetic reproduction data.
- Evaluate improvement through escaped regressions, recurring failures, and rework needed,
  rather than the number of rules or tests added. Recheck whether the protection is effective.
- Keep this file focused on durable repository rules, place specialized procedures in the
  relevant skills, and automate mechanically verifiable requirements where useful. When
  updating guidance, consolidate duplicates and remove obsolete instructions only after
  verifying that their guarantees remain covered or are intentionally retired.
