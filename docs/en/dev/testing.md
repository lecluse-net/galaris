<p align="right"><a href="../../fr/dev/testing.md">Français</a> · <strong>English</strong></p>

# Testing behavior and understanding the result

A passing suite validates its scenarios with their inputs and dependencies. It does not
prove every possible interaction. Choose the layer that can observe the failure you want
to detect, and assert the resulting behavior.

## Start from business behavior, module by module

The [functional catalogue](functional-tests.md) connects business responsibilities to existing
suites. It provides starting points, not an exhaustive certification. Describe the actor,
action and observable result first, including denied access or forbidden effects where relevant.
The [File Share MCP/directory comparison](file-share-navigation.md) distinguishes fixture
instrumentation checks from campaigns with a real harness and model.
Find the existing proof and strengthen or parameterize it before adding another test.

Keep domain tests alongside their module and cross-domain scenarios in `back/tests/` or
`e2e/specs/`. Integration scenarios use real services, schemas, authorization and persistence;
doubles replace providers, transports and autonomous scheduling. No wholesale relocation or
additional BDD framework is needed.

A narrow viewport is a usage condition: authoring a skill or editing a document must work.
It does not justify freezing button rows, margins or historical colors. Assert geometry only
when it proves a functional requirement, such as unclipped printed tables or commands remaining
reachable while scrolling. Persisted theme preferences and authored document styles are data;
the exact pixels of editing controls are not.

Diagnose failures before changing expectations. Distinguish product regressions, invalid
fixtures and intentional, documented contract changes. Existing Make targets and CI jobs
collect the scenarios. Their success should be required before merging; local workflow YAML
alone does not prove that remote branch protection is enabled.

## Decide frontend coverage

A permanent test protects a durable guarantee. A quick request or a new screen does not
require a new test for every adjustment. Request duration does not determine risk: a small
saving fix may need protection, while a series of button adjustments may need visual
inspection only.

| Kind of change | Expected verification |
|---|---|
| Button shape, spacing, local color, icon, wording or visual grouping | Inspect the rendered result and reuse existing checks; do not add or expand an automated test for this adjustment |
| First draft of a page and successive layout adjustments | Inspect each iteration visually; keep provisional composition out of permanent assertions |
| Business rule, permissions, validation, saving, draft preservation, error or late response | Strengthen existing coverage, or add a targeted scenario when the guarantee is missing |
| Documented shared guideline: modals, pagination, i18n or the mobile/desktop boundary | Centralize reusable coverage that detects violations of the rule within its scope |

Build functional protections as soon as their contract is established, even while the page
layout evolves. Unit tests execute logic and state; they do not search for a CSS class or
template fragment to freeze a button. Avoid full-page snapshots that turn a first draft
into an implicit contract.

For modals, start from `front/browser-tests/dialogs.spec.mjs`: backdrop dismissal, accessible
closing, cancellation without confirmation and reopening. Extend this shared scenario if
a guarantee is missing. Documented structural conventions, such as the shared header or
the ban on options preventing backdrop dismissal, can use a lint/AST check covering the
relevant components. That check does not replace the actual click proving dismissal.
An explicit shared visual rule can be protected at the shared layer; this does not justify
freezing every button's color or shape.

Prefer shared components and parameterized variants over a test per page or modal. Add a
consumer scenario only for a distinct risk, such as draft preservation or destructive
confirmation. Before adding coverage, name the durable failure it detects and find existing
coverage. When revisiting old tests, remove local aesthetic assertions and consolidate
duplicates, recording the retired constraint and where remaining guarantees are protected.
Do not delete a permissions or data test because it also checks a presentation detail.

Frontend scenario cleanup removes five cases: the two editor toolbar skin comparisons
under different CSS loading orders, the two HTML thumbnail frame background/filling checks,
and the dark-mode repetition of the card/ZIP workflow. It also retires local colors,
alignments, the PDF player's arbitrary aspect ratio, button/status glyphs and prohibitions
on breaking a description word in mixed scenarios. These preferences are no longer
automated contracts.

Card/ZIP workflows, attachment insertion, media playback and PDF opening remain in
`document-resources.spec.mjs`. Pinned toolbars and keyboard formatting remain in
`editor-toolbar.spec.mjs` and `mobile-editor-toolbar.spec.mjs`. Decoding, bounded reads
and painted graph proportions remain in `document-thumbnails.spec.mjs` and
`thumbnail-fit.spec.mjs`; thumbnail generation tests retain proportions and transparency.
`dialogs.spec.mjs` retains dismissal, cancellation and reopening. Unit tests for logic,
stores, caches and authorization are preserved.

## Commands

Run toolchains in containers. Backend tests and E2E workflows create their own databases.

| Need | Command | Evidence |
|---|---|---|
| Targeted backend | `make tests ARGS=messenger` | Rust tests matching the filter |
| Agent inference | `make tests-rust-agent` | Synthetic providers, Chat and Work |
| Backend | `make tests` | Rust server with disposable PostgreSQL |
| Types, frontend units and translations | `make typecheck` | cargo check, vue-tsc, fast Node tests and catalog consistency |
| Real Vue components in Chromium | `make tests-front-components` | DOM, events, computed styles and explicitly intercepted HTTP requests |
| Selected components | `make tests-front-components ARGS='chat.spec.mjs voice.spec.mjs'` | Selected scenarios in the same isolated environment |
| TypeScript gate effectiveness | `make tests-front-tooling` | Deliberately invalid disposable copies are rejected |
| Full application workflows | `make tests-e2e` | Production frontend, historical API, PostgreSQL and WebSocket in Chromium, Firefox and WebKit |
| Agent facade and assembled interface | `make tests ARGS=--agent-browser` | Chromium by default, other engines via `AGENT_BROWSER=firefox` or `AGENT_BROWSER=webkit`, Vue, Rust server, Chat approval, Work execution, Socket.IO and file journals with a simulated model |
| Module boundaries | `make architecture-check` | Current generated map and structural contracts |
| Browser collection | `make tests-focus-gates` | Both configurations accept ordinary tests and reject `test.only` |


Inside the frontend container, `npm test` collects `*.test.mjs`. The expensive tooling
test is a `*.check.mjs`, run separately in CI and by `make quality`. Component scenarios
are `*.spec.mjs`, collected by their mandatory Make target and CI job rather than Node.

## Select the layer

- **Unit:** execute the function, complete TypeScript module or real store; replace only
  necessary dependencies. Check outputs, state, requests and forbidden side effects.
- **Database:** `db` and `client` fixtures share an outer transaction with savepoints.
  An application `commit()` does not imply an independent commit. `committed_database`
  supplies independent connections and real commits for locking and visibility tests.
- **HTTP:** a direct service call does not prove router authorization. Test denied requests
  as well as success. The ordinary ASGI client does not replace full startup, lifespan
  and workers exercised by E2E workflows.
- **Browser component:** mount real Vue, Quasar, Pinia, i18n and services. Fixtures replace
  HTTP responses rather than application functions. An unexpected API request fails the
  test. Exercise keyboard input, dismissal, permissions, delayed requests, revisions and
  relevant viewport sizes.
- **Static contract:** use AST, evaluated configuration or parsed catalogs when structure
  is the actual requirement. Finding a `v-if`, CSS class or comment does not prove UI behavior.

Component tests run on an internal Docker network, without backend, host ports or external
accounts. Audio input is synthetic. Socket.IO events are injected into the listeners actually
registered by the application; E2E tests additionally exercise network transport. Component
navigation uses a memory router; full workflows exercise production routing.

The runner removes only its own project and volumes. Failure traces, screenshots, HTML reports
and service logs remain in `artifacts/front-components/<project>/`. Source is copied to a temporary
directory at startup so concurrent edits cannot reload an active test. Dependencies live in a Docker volume.

## External bridges and AI quality

Real-provider journeys require an isolated installation, dedicated accounts and explicit authorization. Tools tied to retired internal interfaces have been removed. Verify persisted effects through public APIs and record untested cases.

Deterministic agent and memory evaluations protect wiring, rules, isolation and output formats.
Controlled responses do not measure a real model's general judgment. Real Lab evaluations
remain separate from deterministic tests of its forms, authorization and publication.

## Coverage and regressions

Python coverage thresholds, mutation tests and historical JUnit evidence no longer measure the current server. Verify Rust behavior with an isolated database. Historical browser tests and migration checks build their reference image from Git.

## Model and bridge qualification

## GitLab activation

The `perso/genial` remote uses GitLab. `.gitlab-ci.yml` provides typing/build, testing,
security, restoration and upgrade gates. It requires a dedicated Shell runner tagged
`galaris-quality`, with Docker Compose, Make, Bash, Git and jq; Python and Node remain
inside Docker. A GitLab schedule adds load tests. Manual release qualification requires the
previously deployed image and does not deploy anything. GitHub workflows remain usable
for a mirror.

A Maintainer must enable `only_allow_merge_if_pipeline_succeeds`, reject skipped pipelines
and restrict `main` changes to validated merges. On September 11, 2026, remote inspection
showed the first setting disabled and Maintainer pushes allowed. GitLab validated the syntax;
the Developer account cannot enable these settings or simulate a pipeline on `main`.
Versioned YAML alone does not mean the gates are active.
