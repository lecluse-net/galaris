<p align="right"><a href="../../fr/dev/make-commands.md">Français</a> · <strong>English</strong></p>

# Make command catalog

The targets below come from the repository's six `Makefile` files. At the root, use
`make help` for current help and `make <target>` to run a command.
The `Makefile` remains authoritative. Standard installation: **`make install` → configure
`.env` and `compose.override.yaml` → `make start`**; see the [installation guide](../admin/installation.md).

## Stack and operations

| Target | Purpose |
|---|---|
| `help` | List public commands. |
| `install` | Choose PostgreSQL and an available port (8484 by default), prepare configuration and secrets; `INSTALL_PORT` supports automation. |
| `build` | Build images with cache without changing containers. |
| `start` | Initialize a new project, migrate a supported installation or reuse installed Rust containers. |
| `stop` | Stop the stack while preserving containers. |
| `uninstall` | Remove project containers and networks; separately offer deletion of volumes, local Compose images and orphan containers (default: no). |
| `uninstall FORCE` | Automatically accept all three confirmations: delete volumes and their data, local Compose images and orphan containers belonging to the project. |
| `restart` | Run `stop`, then `start`. |
| `restart-service` | Restart one service without rebuilding; `SERVICE` is required. |
| `status` | Display container status; optionally filter with `SERVICE`. |
| `update` | Rebuild Rust from local sources or select a compatible revision with `VERSION`. Outside development, `RELEASE_DIR` deploys a qualified bundle without rebuilding. |
| `save` | Archive PostgreSQL and `/data` except `/data/files`; optional `FILE`. Briefly stop active application services, then resume them. |
| `restore` | Verify and restore `FILE=<archive>` or an archive supplied as the second argument; retain a recovery archive and leave services stopped. `/data/files` stays intact for separate rsync management. |
| `update VERSIONS` | List all tags (highest versions first), then all branches alphabetically, from the configured Git remote, without deploying or modifying local sources. |
| `logs` | Follow all logs. |
| `logs-back`, `logs-front`, `logs-search` | Follow the selected service's logs. |
| `check-search` | Probe sources and degradation using four real public queries; opt-in diagnostic, separate from the healthcheck. |
| `logs-browser` | Follow isolated browser logs. |
| `status-executor` | Inspect the SSH executor and run its health check. |
| `logs-executor` | Follow SSH executor logs. |
| `backup-executor` | Back up executor homes, keys and registry to `backups/`. |
| `clean` | Delete stack containers and volumes. Destructive. |

In development, Vue uses hot reload. To apply Rust server changes, run
`make update`. For backup and restore of a qualified bundle, retain the complete
`RELEASE_DIR` and the installed images.
`restart-service` restarts one service without building.
`uninstall` asks separately before deleting volumes, local images (`--rmi local`) and orphan
containers of the project. Explicitly tagged images and shared cache are preserved; no global
`prune` is run. `clean` deletes volumes without confirmation.
`make uninstall FORCE` automatically accepts every proposed deletion without user input,
including permanent deletion of volume data.

```bash
make status
make status SERVICE=browser-executor
make restart-service SERVICE=browser-executor
make restart-service SERVICE=ssh-executor
```

These commands use the Compose files selected for the current environment.
`status-executor` adds an SSH health check to container status.

## Development and maintenance

In development, `make generate-accessors` reads the Rust server declarations to
generate the TypeScript accessors.
It does not synchronize PostgreSQL.

The four `rebuild-*` commands run on the active Rust server and modify the
selected installation. Use `ARGS="--item-id UUID"` to restrict link
reconciliation to one memory item.

| Target | Purpose |
|---|---|
| `sync-db` | Synchronize schema and datasets without restarting, only with `APP_ENV=dev`. |
| `upgrade-deps-back` | Update `back/Cargo.lock` with the Cargo version used to build the server. |
| `upgrade-deps-front` | Update and install npm dependencies. |
| `desktop-deps` | Update the desktop npm lock in Docker. |
| `desktop-build` | Check types and build the launcher and Electron entrypoints in Docker. |
| `desktop-package` | Build x64 Linux AppImage and Debian packages in `desktop/release/`. |
| `desktop-package-windows` | Build the unsigned x64 Windows installer in Docker/Wine. |
| `tests-desktop` | Verify rules, updates and Electron journeys with isolated synthetic servers. |
| `rebuild-source-memory` | Rebuild missing or stale Agent/Goal projections. `--all` refreshes all projections and `--recreate` replaces their UUIDs. The supported provider is `native`. |
| `rebuild-messenger-contacts` | Rebuild contact memories from the Messenger journal. |
| `rebuild-memory-index` | Queue semantic index rebuilds; options through `ARGS`. |
| `rebuild-memory-links` | Reconcile derived memory links; options through `ARGS`. |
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

## Retained scope

The `logs-*` shortcuts remain available. Targeted inspection and restarts use `status`
and `restart-service` with `SERVICE`; the `status-executor` diagnostic remains distinct.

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
