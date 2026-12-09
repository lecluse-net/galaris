---
title: 'Make Rust the sole database upgrade authority'
type: refactor
created: '2026-12-09'
status: blocked
blocked_reason: 'The existing end-to-end DbAdmin engine creates a temporary comparison schema and can create migration archives. The operator forbids creating databases or schemas, so do not run it pending clarification or a separate engine change.'
baseline_revision: 'f3ec0ab774c1861dcf813412ff42f3ff2404ca8b'
route: full
route_source: auto
risk: high
review: quick
review_source: pinned
lenses_ran: [quick]
context: [AGENTS.md, project/decisions/0334-standalone-rust-backend.md]
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

Deployments must have one PostgreSQL convergence authority. The operator chose fixed Rust + Python coexistence. Qualified Rust routes move to the Rust API, with Python retaining the remaining API routes, WebSockets and workers. Native Rust DbAdmin in coexistence mode owns schema, migration actions, reference datasets and privileges, without a backend-mode selector or an Atlas fallback. A successful update on a populated Python 0.3.1 database, then a second run without a business-data or schema delta, demonstrates the cutover.

## Boundaries & Constraints

**Always:** Stop application traffic before an update mutates the shared database, preserve its lock and diagnostics, and start the application only after convergence. A runtime may still write its own business data. Infrastructure backups, restores and unrelated editor updates are distinct operations.

**Never:** Connect an old Python release to an already migrated database as a rollback, run two convergence engines on one target, or intervene directly on production. Old images may build fixture databases for historical upgrade tests without exposing their DbAdmin in the new installation.

| ID | Scenario | Input / State | Expected Output / Behavior | Error Handling |
|----|----------|--------------|----------------------------|----------------|
| AC-1 | Initial install or upgrade | Empty PostgreSQL or populated Python 0.3.1 database | Native DbAdmin converges before an application backend serves requests | A nonconverged run stops the deployment and retains the original diagnostic |
| AC-2 | Reapply | Successfully upgraded database | No new schema or reference-data changes and seeded user data remains available | No Python or Atlas fallback |
| AC-3 | Old configuration | Existing environment or containers from a Python deployment | No environment setting selects the convergence engine | Do not blindly reuse an obsolete backend container |

</frozen-after-approval>

## Code Map

- `Makefile`, `.env.example`, `bin/start.sh`, `bin/update-runtime.sh`, `bin/refresh-documentation.sh`, and `compose*.yaml` contain the existing backend selector, startup ordering, migration, and CLI calls. Preserve readiness, lock and error evidence.
- `back/Dockerfile`, `back/entrypoint.sh`, `compose.dev.yaml`, and `back/core/dbadmin/` carry Atlas and the legacy updater. `back/modules.py` discovers Python contributions. Distinguish application runtime contracts from old migration helpers before removing imports.
- `back-rust/src/modules.rs`, `back-rust/src/core/dbadmin/mod.rs`, and `pilot-rust/compose.coexist.yaml` expose native and coexistence targets. The latter preserves the legacy LLM provider shape and prepares Web Push startup. A fresh coexistence database also needs the `llm_chatgpt_settings` table read by `back/app/llm/provider_capacity.py`.
- `compose.release-build.yaml`, `bin/build-release.sh`, `bin/update-release.sh`, and release qualification currently assume a Python backend image. `bin/test-back.sh`, `bin/test-upgrade.sh`, and standalone test compositions contain additional calls to the legacy updater.
- `front/Dockerfile` and `front/env.d.ts` carry the frontend form of the selector. Preserve existing HTTP contracts for the chosen runtime. `bin/test-rust-deployment.sh` already exercises migration from a pinned legacy image, lock failure, replay and restore.
- Preserve the Python service name `backend` and its data mounts so `bin/backup.sh`, Python operational tooling, WebSockets, and unported domain workers retain their current consumer contracts. Configure its `python-back` network alias for the Rust health probe, or adapt the probe consistently. Respect concurrent changes outside the cutover files, especially Rust Memory and its contracts.

## Tasks & Acceptance

**Execution:**

- [ ] `Makefile`, `compose*.yaml`, `bin/start.sh`, `bin/update-runtime.sh`, `front/nginx.conf` and Vite proxy — make coexistence the sole standard deployment, routing the existing qualified pilot routes to a fixed Rust peer and removing the mode selector and Python convergence calls. A build or update must not bring application services up prior to the one-off Rust migration. Preserve Python-only paths and do not fall back on Rust failure.
- [ ] `back/Dockerfile`, `back/entrypoint.sh`, `back/core/dbadmin/`, `back/modules.py`, and Python test/bootstrap scripts — remove Atlas and the active Python convergence pipeline, retaining only application dependencies and intentional legacy fixture calls. Assess data contributions before deleting active coverage.
- [ ] `compose.release-build.yaml`, `bin/build-release.sh`, `bin/update-release.sh`, `bin/test-release.sh`, and `compose.release-e2e.yaml` — include and qualify the exact Rust companion image. Reject a bundle without its Rust counterpart before stopping services. Keep Python documentation indexing, editors, and data-volume setup as applicable.
- [ ] `bin/test-update.sh`, `bin/test-rust-deployment.sh`, FR/EN developer and operator guides, and decision `0334` — verify the standard path and document migration, failures and restore. Regenerate the project maps.

**Acceptance Criteria:**

- When the new Python backend image is built, it does not contain Atlas or offer a database convergence command.
- When `make sync-db` is used in development, only Rust DbAdmin is invoked.
- When the update succeeds, readiness follows convergence and source/release image identity is verifiable. Authentication, an unported Python API and a routed Rust API work against the same database.

## Implementation Notes

- The operator authorized porting the remaining Service migrations. The target is a populated stock 0.3.1 fixture. Verify identity-preserving renames, inherited and explicit policy transfers, invalidation of pending approvals when their authority changes, rollback on unsafe conflicts, and a no-op replay before calling this path qualified.
- Native transfers now cover legacy Administration, Agent, Goal, Process, Services, Conversation subfamilies, Work policies, Audio, Image and Search. Skills continues to use its existing native migration. The old LLM global unique index has a coexistence-only atomic replacement. None of the added transfers uses `CREATE DATABASE` or `CREATE SCHEMA`.
- Before the operator set the no-create constraint, an isolated historical fixture from the real 0.3.1 source exercised the Service transfers, stable account IDs/scope, retained audit receipts, and an unchanged replay after an exploratory fixture-only workaround for the LLM index. Separately, fresh coexistence and family rollback/transfer/replay passed on disposable PostgreSQL. Those runs predated the final index action and do not qualify the final complete upgrade.
- After the constraint, removed the newly added test database/schema creation, did not run further PostgreSQL work, and compiled the final DbAdmin-only source verifier. The existing engine still materializes its target in a transactional comparison schema and can use persistent archive schemas for older domains, so a `make update` under a strict no-schema-create policy remains blocked.
- The source and release update paths share the Rust convergence gate. Python remains the API and worker owner for unported surfaces. The frontend routes the qualified companion endpoints from one rule file in both development and production, without failover.
- Atlas and the Python convergence CLI are no longer part of current images. Historical-image tests intentionally retain calls to their old executable. Python domain write helpers and standalone source accessor generation do not perform deployment convergence.
- Passed `make tests-update`, `make docs-prepare`, `git diff --check`, the frontend build, and the isolated real Vite/Nginx proxy smoke including Rust outage. Seven release-evidence unit tests and three focused Rust rate-limit tests passed.
- 79 focused tests passed on disposable PostgreSQL with the rebuilt Atlas-free Python builder, SHA-checked cached BPMN schemas, and an earlier local Rust companion. Five additional checks reproduced pre-existing scheduler/architecture expectation mismatches. Neither finding qualifies the exact image pair.
- The end-to-end migration, unchanged replay and restore from Python 0.3.1 remain unqualified. The older image was not local and its rebuild failed on the Ubuntu package mirror. Full and single-job reduced Rust checks were killed by SIGKILL. A production Python image build was also blocked by HTTP 403 while fetching BPMN schemas.

## Plan Change Log

## Review Triage Log

| Review finding | Evidence and resolution |
| --- | --- |
| Failed convergence loses restore metadata and predecessor identity | Verified against `bin/backup.sh` and release promotion. Updates retain stopped containers until convergence and fence plain startup until a retry, covered by `make tests-update`. |
| A source downgrade can invoke Atlas | Verified against the 0.3.1 entrypoint. The current updater rejects pre-coexistence source references before checkout. Regression exercised by the Git update fixture. |
| The two API containers can target different databases | Verified against Compose interpolation precedence. The shared coordinates are explicit, and the effective settings are compared before a source or bundle update stops traffic. Compose config and injected failures checked. |
| Required historical Service transfers can be skipped with a converged verdict | Verified against the 0.3.1 Service definitions and the Rust catalogue. The hybrid update now refuses before application changes and names the unported codes. Native transfer and exact migrated acceptance/replay remain outstanding. |
| Rust routes lack the trusted-host guard | The companion checks deployment hosts, explicit aliases, and the runtime harness API host before applying its limiter. Full Rust compilation after the patch was not available. |
| The private readiness probe consumes a public rate-limit bucket | The private Python readiness request no longer consumes that bucket. A targeted API regression is included but was not run after the patch. |

## Verification

- `make tests-update` — prove sequencing, failure propagation and no Python migration fallback.
- Rehearse the populated Python 0.3.1 upgrade using the chosen candidate images and isolated PostgreSQL — compare fixture data, grants, second run, locked failure and restore.
- `make docs-prepare` and `git diff --check` — prepared maps and clean patch.
