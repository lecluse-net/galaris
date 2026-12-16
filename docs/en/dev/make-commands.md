<p align="right"><a href="../../fr/dev/make-commands.md">Français</a> · <strong>English</strong></p>

# Make command catalog

At the repository root, `make` and `make help` show the eleven application
commands. `make help-dev` lists development tools and tests. For the first
installation, follow the [installation guide](../admin/installation.md).

## Operations

| Command | Purpose |
|---|---|
| `make help` | List these commands. |
| `make install` | Prepare configuration, secrets and the port (8484 by default). Set `INSTALL_PORT` to automate port selection. |
| `make start` | Initialize a new installation or start the existing containers. |
| `make stop` | Stop services while preserving containers and data. |
| `make update` | Update a compatible running installation online. Migration requires an already stopped installation. |
| `make log` | Follow logs. Add `SERVICE=backend`, `SERVICE=frontend`, `SERVICE=search`, `SERVICE=browser-executor` or `SERVICE=ssh-executor` to select a service. Use `make logs-back` as a shortcut for `make log SERVICE=backend`. |
| `make health` | Probe API, database and worker readiness through the gateway or frontend. |
| `make restart` | Stop and start the application. |
| `make uninstall` | Remove services and networks. Choose separately whether to delete volumes, local images and orphan containers. |
| `make save` | Archive PostgreSQL and `/data` except `/data/files`. Briefly stop and resume active services. |
| `make restore FILE=<archive>` | Restore offline and leave services stopped. `make restore <archive>` is also supported. |

`make health` uses internal port 8484 on the service receiving traffic.
It returns a nonzero exit code for an unreachable service, an invalid response
or a failed check, including degraded operation. Inspect `make log SERVICE=backend`
for details. The local probe does not test the external TLS proxy.

`make update VERSIONS` lists tags and branches without deploying.
`VERSION=<ref>` selects sources. Outside development, `RELEASE_DIR=<directory>`
deploys qualified images without rebuilding. Keep that directory and the images
for backup and restore. Back up `/data/files` separately with rsync.

**`make uninstall FORCE` accepts all three deletions without confirmation and
permanently erases data in Compose-managed volumes.** Explicitly tagged images
and shared build cache are preserved.

## Manual rebuilds

These commands modify data on the running installation. Use
`make rebuild-memory-index ARGS='--all'` to queue a full background rebuild.
To limit link reconciliation to one memory item, use
`make rebuild-memory-links ARGS='--item-id UUID'`.

| Command | Purpose |
|---|---|
| `make rebuild-source-memory` | Repair Agent and Goal projections. `--all` refreshes all projections and `--recreate` renews their UUIDs. |
| `make rebuild-messenger-contacts` | Rebuild contact memories from the Messenger journal. |
| `make rebuild-memory-index` | Queue semantic index rebuilds. |
| `make rebuild-memory-links` | Reconcile derived memory links. |

## Maintenance scripts

Run `bash bin/maintenance.sh --help` to see the maintenance operations.

| Action in `bin/maintenance.sh` | Purpose |
|---|---|
| `status-executor` | Inspect the SSH executor and run its health check. |
| `backup-executor` | Back up SSH home directories, keys and registry in `backups/`. |

For [Desktop](desktop.md), use `bash bin/desktop.sh` with `install`,
`build`, `package` (Linux) or `package-windows`.

## Development

Run commands from `tooling/make/dev.mk` at the repository root.
Use `make help-dev` for the full list grouped by purpose.

| Target | Purpose |
|---|---|
| `build` | Build images without changing containers. |
| `status` | Inspect containers with an optional `SERVICE` filter. |
| `restart-service` | Restart the service selected by `SERVICE` without rebuilding. |
| `check-search` | Test search using four real public queries. |
| `sync-db` | Synchronize schema and data without restarting in development. |
| `generate-accessors` | Generate TypeScript accessors from the Rust server without synchronizing the database. |
| `upgrade-deps-back` | Update the Cargo lockfile with the build toolchain. |
| `upgrade-deps-front` | Update and install npm dependencies. |
| `tests-desktop` | Test Electron workflows in isolation. |
| `project-context` | Regenerate the project and frontend menu maps from code, offline. |
| `project-context-check` | Check project and menu map freshness. |
| `docs-prepare` | Regenerate maps and check the FR/EN corpus offline before validation. |
| `docs-check` | Check maps, documentation sources and links without regeneration. |
| `docs-update` | In development, prepare documentation, verify the live corpus and synchronize lexical retrieval. |
| `architecture-baseline` | Update debt baselines after reviewing the diff; only these two JSON outputs are writable. |
| `architecture-check` | Check the map, boundaries and architecture tests. |
| `qualify-lab` | Start an explicitly budgeted Lab exercise or compare runs; `ARGS`, `LAB_ACCESS_TOKEN`. |
| `benchmark-operating-knowledge` | In development, freeze or execute a paired operating-guide comparison; `ARGS='--max-cost 5 [--run]'`. Evidence stays under `artifacts/`. |
| `qualify-matrix` | Send synthetic text/file to an explicitly authorized Matrix test room. |

Management diagnostics use the `rust-backend` service.
See [Testing behavior](testing.md).

## Validation and delivery

| Target | Purpose |
|---|---|
| `typecheck` | Cargo check, vue-tsc, frontend unit tests and i18n parity. |
| `lint` | Rust Clippy and frontend lint. |
| `format-check` | Check Rust formatting with rustfmt. |
| `tests`, `tests-rust` | Build the Rust server and test HTTP probes on disposable PostgreSQL. |
| `typecheck-python`, `lint-python`, `format-check-python` | Check types, lint and formatting of the Python archive. |
| `tests-python` | Python tests with ephemeral PostgreSQL; selection through `ARGS`. |
| `tests-recovery` | Selected recovery, durable receipt, retry and attempt ownership tests. |
| `tests-harness-contracts` | Harness contracts, adapters and Work integration. |
| `tests-providers` | Provider contracts without external API calls. |
| `tests-load` | Mixed local WebRTC, HTTP and file load while maintaining the lease. |
| `tests-browser` | Browser executor unit tests. |
| `tests-executor` | SSH registry concurrency and real Unix permissions. |
| `tests-front-tooling` | Verify that the TypeScript gate rejects invalid code. |
| `tests-front-components` | Real Vue/Quasar component interactions in an isolated browser. |
| `tests-processes` | Qualification of the Process engine, Lab, launch flows and editor. |
| `tests-processes-e2e` | Process workflows through the isolated application in Chromium, Firefox and WebKit. |
| `tests-focus-gates` | Verify that Playwright configurations reject focused tests. |
| `tests-e2e` | Browser workflows and PWA updates in an isolated stack. |
| `tests-update` | Verify installation, preserved configuration, updates and failures with simulated Docker. |
| `tests-backup` | Exercise `make save/restore` with isolated Docker/PostgreSQL, integrity checks and the rsync exclusion. |
| `tests-documentation` | Verify the offline documentation runner, then its confinement in real containers. |
| `tests-install` | Install an isolated copy with new volumes, check HTTP readiness and preserve containers across stop/start. Test port defaults to `INSTALL_TEST_PORT=18484`. |
| `tests-validation-source` | Verify preservation and fingerprinting of uncommitted changes during validation. |
| `tests-coverage` | Run backend coverage, produce reports and enforce thresholds. |
| `coverage-check` | Check existing coverage reports and changed branches. |
| `tests-mutations` | Check selected mutations on disposable source copies. |
| `regression-check` | Check links between regressions and successful test/mutation reports. |
| `quality` | Run local checks; some require the active development stack. |
| `validate` | Qualify an isolated snapshot, including uncommitted changes, without the development stack. |
| `security-check` | Scan dependencies, secrets and sensitive code. |
| `dependencies-audit` | Produce the [dependency and version report](security-validation.md) across subprojects; `FAIL_ON=HIGH` by default, `ALL_VERSIONS=1` for transitive versions, local images with `IMAGES='image1 image2'`. |
| `tests-dependencies-audit` | Verify discovery, reporting and scanner/registry failures using synthetic cases. |
| `tests-restore` | Rehearse database, file and key restoration on isolated data. |
| `tests-upgrade` | Rehearse an isolated upgrade from `UPGRADE_PREVIOUS_IMAGE` or `UPGRADE_FROM`. |
| `build-release` | Build/export immutable images from `RELEASE_REF` (committed HEAD by default). |
| `tests-release` | Qualify the exact production images in `RELEASE_DIR`. |

`validate` and `quality` use different environments and steps. Before publishing without CI,
run `make validate` and read its report; `make quality` is not a substitute.

## Verification scope

`quality` is retained for checks against the existing development environment.
`validate` freezes sources and runs checks in isolation, including the harness contracts.
Run `make tests-embedded-harness-image` separately to qualify the embedded SDKs.
`quality` and `validate` are not aliases.

Test targets support focused checks, CI or release qualification. A target called by another
target remains useful for rerunning a single check.

The offline documentation commands go through neither the application Compose file nor its
`.env`: they analyse a filtered snapshot of the sources and write only the expected outputs.
Details in [Tests and typing](README.md) and decision
[0137](../../../project/decisions/0137-offline-documentation-toolchain.md).
