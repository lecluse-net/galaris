# Preserve an explicit shell override across the defaults loaded from .env.
GALARIS_APP_ENV_ORIGIN := $(origin APP_ENV)
GALARIS_REQUESTED_APP_ENV := $(APP_ENV)
-include .env
ifeq ($(GALARIS_APP_ENV_ORIGIN),environment)
APP_ENV := $(GALARIS_REQUESTED_APP_ENV)
endif
APP_ENV ?= prod
export APP_ENV
# VERSION is passed as an environment value, never interpolated into shell code.
export VERSION RELEASE_DIR
GALARIS_BACKUP_ARCHIVE := $(if $(FILE),$(FILE),$(if $(filter restore,$(firstword $(MAKECMDGOALS))),$(word 2,$(MAKECMDGOALS))))
export GALARIS_BACKUP_ARCHIVE
GALARIS_BACKUP_KEEP_STOPPED := $(KEEP_STOPPED)
export GALARIS_BACKUP_KEEP_STOPPED

# Application name, overridable through .env and used for container names.
APP_NAME ?= galaris
export APP_NAME
APP_HOST ?= http://localhost:8484
WEBRTC_TURN_MODE ?= embedded
POSTGRES_MODE ?= embedded
override GALARIS_BUILD_VERSION := $(shell git describe --tags --exact-match --exclude 'desktop-*' 2>/dev/null || git symbolic-ref --short HEAD 2>/dev/null || git rev-parse --short HEAD 2>/dev/null || printf unknown)
export GALARIS_BUILD_VERSION
override GALARIS_BUILD_REVISION := $(shell git rev-parse HEAD 2>/dev/null || printf unknown)
export GALARIS_BUILD_REVISION

# Base compose command configuration
# Include the legacy service definition for offline tools and migration
# inspection. Runtime activation always applies the standalone overlay last.
COMPOSE_TOOLING := $(if $(wildcard compose.tools.yaml),-f compose.tools.yaml)
COMPOSE_FILES := -f compose.yaml $(COMPOSE_TOOLING)
COMPOSE_REFERENCE = $(COMPOSE_FILES) -f compose.reference-tools.yaml
COMPOSE_STOP_FILES := -f compose.yaml $(COMPOSE_TOOLING) -f compose.turn.yaml

ifeq ($(POSTGRES_MODE),embedded)
	COMPOSE_FILES += -f compose.postgres.yaml
	COMPOSE_STOP_FILES += -f compose.postgres.yaml
else ifneq ($(POSTGRES_MODE),external)
	$(error POSTGRES_MODE must be 'embedded' or 'external')
endif

ifeq ($(WEBRTC_TURN_MODE),embedded)
	COMPOSE_FILES += -f compose.turn.yaml
endif

# Prefer the current override name, but keep existing installations operational
# until `make install` migrates their legacy file.
ifneq ($(wildcard compose.override.yaml),)
	COMPOSE_FILES += -f compose.override.yaml
	COMPOSE_STOP_FILES += -f compose.override.yaml
else ifneq ($(wildcard docker-compose.override.yaml),)
	COMPOSE_FILES += -f docker-compose.override.yaml
	COMPOSE_STOP_FILES += -f docker-compose.override.yaml
endif

# Development-specific mounts and commands must win over installation defaults.
ifeq ($(APP_ENV),dev)
GALARIS_DEV_SOURCE_GID ?= $(shell id -g)
export GALARIS_DEV_SOURCE_GID
	COMPOSE_FILES += -f compose.dev.yaml
	COMPOSE_STOP_FILES += -f compose.dev.yaml
endif
ifneq ($(wildcard artifacts/online/compose.json),)
	COMPOSE_STOP_FILES += -f compose.online.yaml -f artifacts/online/compose.json
endif

# Remove only disabled optional services, without loading their Compose files or
# deleting their volumes. Other project containers remain untouched.
UNUSED_SERVICES := $(if $(filter external,$(POSTGRES_MODE)),postgres) $(if $(filter embedded,$(WEBRTC_TURN_MODE)),,turn)
export GALARIS_UNUSED_SERVICES = $(strip $(UNUSED_SERVICES))
define STOP_UNUSED_SERVICES
	@for service in $(UNUSED_SERVICES); do \
		containers=$$(docker ps -aq --filter "label=com.docker.compose.project=$(APP_NAME)" --filter "label=com.docker.compose.service=$$service") || exit $$?; \
		if [ -n "$$containers" ]; then docker stop $$containers && docker rm $$containers || exit $$?; fi; \
	done
endef



help: ## List available commands
	@echo "Available commands:"
	@echo ""
	@awk 'BEGIN {FS = ":.*?## "} /^[a-zA-Z0-9_-]+:.*?## / {printf "\033[36m%-20s\033[0m %s\n", $$1, $$2}' $(MAKEFILE_LIST)
	@echo ""
	@echo "Use 'make <command>' with one of the commands above."
.PHONY: help

save: ## Save PostgreSQL and data except data/files (optional FILE=<archive>)
	@bash bin/backup.sh save $(COMPOSE_FILES)
.PHONY: save

restore: ## Restore an archive offline: make restore FILE=<archive> or make restore <archive>
	@bash bin/backup.sh restore $(COMPOSE_FILES)
.PHONY: restore

ifeq ($(firstword $(MAKECMDGOALS)),restore)
ifneq ($(word 3,$(MAKECMDGOALS)),)
$(error restore accepts one archive; use FILE=<archive> for paths containing spaces)
endif
ifneq ($(word 2,$(MAKECMDGOALS)),)
$(word 2,$(MAKECMDGOALS)):
	@:
.PHONY: $(word 2,$(MAKECMDGOALS))
endif
endif

memory-benchmark: ## Generate, validate or score an entirely synthetic memory recall corpus (ARGS)
	@bash bin/memory-benchmark.sh $(ARGS)
.PHONY: memory-benchmark





# ====================================================================================
# Usual container administration commands
# ====================================================================================

start: ## Start Rust, initialize a new source installation or migrate an existing one
	@test -f .env || { echo "Run make install, configure .env, then run make start."; exit 2; }
	@status=0; bash bin/start.sh $(COMPOSE_FILES) || status=$$?; \
	if [ "$$status" -eq 11 ]; then \
		$(MAKE) _start-backend; \
	elif [ "$$status" -eq 12 ]; then \
		$(MAKE) _init-backend; \
	elif [ "$$status" -ne 0 ]; then \
		exit "$$status"; \
	fi
	@echo "Open $(APP_HOST) in your browser."
.PHONY: start

_init-backend:
	@test -f .env || { echo "Run make install and configure .env first."; exit 2; }
	@test -z "$${VERSION:-}$${RELEASE_DIR:-}" || { echo "Initialize from the current source checkout."; exit 2; }
	@bash bin/init-rust-only.sh $(COMPOSE_FILES)
	@echo "Open $(APP_HOST) in your browser."
.PHONY: _init-backend

_start-backend:
	@test -f .env || { echo "Configure and start an installation with make start first."; exit 2; }
	@test -z "$${RELEASE_DIR:-}" || { echo "A qualified release requires make update RELEASE_DIR=..."; exit 2; }
	@bash bin/start-rust-only.sh $(COMPOSE_FILES)
	@echo "Open $(APP_HOST) in your browser."
.PHONY: _start-backend

_update-backend:
	@test -f .env || { echo "Configure and start an installation first."; exit 2; }
	@test -z "$${RELEASE_DIR:-}" || { echo "A qualified release requires make update RELEASE_DIR=..."; exit 2; }
ifneq ($(if $(filter 0,$(GIT_UPDATE)),,$(strip $(VERSION))),)
	@bash bin/update-source.sh --rust-only $(COMPOSE_FILES)
	@$(MAKE) _update-backend GIT_UPDATE=0
else
	@bash bin/start-rust-only.sh $(COMPOSE_FILES)
	@echo "Open $(APP_HOST) in your browser."
endif
.PHONY: _update-backend


stop: ## Stop containers without removing them
	@echo "🛑 Stopping containers..."
	docker compose $(COMPOSE_STOP_FILES) stop
.PHONY: stop

uninstall: ## Remove containers and networks; FORCE accepts volume, image and orphan deletion
	$(STOP_UNUSED_SERVICES)
	@bash bin/uninstall.sh $(if $(filter FORCE,$(MAKECMDGOALS)),--yes) $(COMPOSE_STOP_FILES)
.PHONY: uninstall

FORCE:
	@$(if $(filter uninstall,$(MAKECMDGOALS)),:,echo "Use make uninstall FORCE."; exit 2)
.PHONY: FORCE



restart: ## Restart the software
	@echo "🔄 Restarting containers..."
	$(MAKE) stop
	$(MAKE) start
.PHONY: restart



logs: ## Display logs in real time
	@echo "📋 Container logs (Ctrl+C to quit)..."
	docker compose $(COMPOSE_FILES) logs -f
.PHONY: logs



logs-front: ## Display frontend logs only
	@echo "📋 Frontend logs (Ctrl+C to quit)..."
	docker compose $(COMPOSE_FILES) logs -f frontend
.PHONY: logs-front



logs-back: ## Display backend logs only
	@echo "📋 Backend logs (Ctrl+C to quit)..."
	docker compose $(COMPOSE_FILES) logs -f rust-backend
.PHONY: logs-back



logs-search: ## Display search logs only
	@echo "📋 Search logs (Ctrl+C to quit)..."
	docker compose $(COMPOSE_FILES) logs -f search
.PHONY: logs-search

check-search: ## Probe real search availability using a small public corpus (external requests)
	docker compose $(COMPOSE_REFERENCE) run --rm --no-deps -T --entrypoint python backend -m tests.manual.search $(ARGS)
.PHONY: check-search


status: ## Display container status (optional SERVICE=backend|browser-executor|...)
	docker compose $(COMPOSE_FILES) ps $(if $(strip $(SERVICE)),"$(patsubst backend,rust-backend,$(SERVICE))")
.PHONY: status


logs-browser: ## Display isolated browser executor logs only
	docker compose $(COMPOSE_FILES) logs -f browser-executor
.PHONY: logs-browser


restart-service: ## Restart one service without rebuilding (SERVICE=backend|browser-executor|...)
	@test -n "$(strip $(SERVICE))" || { echo "Usage: make restart-service SERVICE=<service>"; exit 2; }
	docker compose $(COMPOSE_FILES) restart "$(patsubst backend,rust-backend,$(SERVICE))"
.PHONY: restart-service


status-executor: ## Display embedded SSH executor status
	docker compose $(COMPOSE_FILES) ps ssh-executor
	docker compose $(COMPOSE_FILES) exec -T ssh-executor python3 /opt/galaris-executor/executord.py healthcheck
.PHONY: status-executor


logs-executor: ## Display embedded SSH executor logs only
	docker compose $(COMPOSE_FILES) logs -f ssh-executor
.PHONY: logs-executor


backup-executor: ## Back up executor homes, keys and user registry
	@mkdir -p backups
	@docker compose $(COMPOSE_FILES) exec -T ssh-executor tar -czf - /data/ssh-executor 2>/dev/null > backups/executor-$$(date +%Y%m%d-%H%M%S).tar.gz
	@echo "Executor backup written to backups/"
.PHONY: backup-executor



clean: ## Clean the environment (removes volumes)
	docker compose $(COMPOSE_STOP_FILES) down -v --remove-orphans
.PHONY: clean



# ====================================================================================
# Installation and initial configuration commands
# ====================================================================================

install: ## Prepare configuration; edit .env, optionally compose.override.yaml, then run make start
	@bash bin/install.sh
	@echo ""
	@echo "✅ Configuration ready."
	@echo "   1. Review .env: APP_HOST is the public address; adjust APP_ENV and TZ as needed. Keep the generated secrets."
	@echo "   2. If needed, edit compose.override.yaml for host ports, volumes and networks. Keep its frontend port consistent with APP_HOST."
	@echo "   3. Run make start to start Galaris and wait for readiness. The first start builds the images automatically."
.PHONY: install

build: ## Build current images with cache without changing containers
	@test -f .env || { echo "Run make install and configure .env first."; exit 2; }
	docker compose $(COMPOSE_FILES) build
.PHONY: build


update: ## Update running services online; VERSION selects sources, RELEASE_DIR selects qualified images
ifneq ($(filter VERSIONS,$(MAKECMDGOALS)),)
ifneq ($(strip $(VERSION)$(RELEASE_DIR)),)
	@echo "VERSIONS cannot be combined with VERSION or RELEASE_DIR."; exit 2
else
	@bash bin/update-source.sh --list
endif
else
	@test -f .env || { echo "Run make install, configure .env, then run make update."; exit 2; }
ifneq ($(strip $(RELEASE_DIR)),)
	@test -z "$${VERSION:-}" || { echo "VERSION and RELEASE_DIR cannot be combined."; exit 2; }
ifeq ($(APP_ENV),dev)
	@echo "RELEASE_DIR is reserved for prod-like environments."; exit 2
else
	@bash bin/update-release.sh "$$RELEASE_DIR" $(COMPOSE_FILES)
endif
else
	@$(MAKE) _update-backend
endif
endif
.PHONY: update


VERSIONS:
	@$(if $(filter update,$(MAKECMDGOALS)),:,echo "Use make update VERSIONS."; exit 2)
.PHONY: VERSIONS

tests-update: ## Verify installation and development/production updates without changing the running stack
	@bash bin/test-update.sh
	@bash bin/test-update-git.sh
	@bash bin/test-update-rust-only.sh
	@bash bin/test-init-rust-only.sh
.PHONY: tests-update

tests-update-online: ## Exercise a real isolated Compose handover and failure paths
	@bash bin/test-online-update.sh
.PHONY: tests-update-online

tests-documentation: ## Verify the offline documentation runner and its real container confinement
	@bash bin/test-documentation.sh
	@bash bin/test-documentation-confinement.sh
.PHONY: tests-documentation

tests-install: ## Test a real fresh installation and stop/start with disposable volumes
	@bash bin/test-install.sh
.PHONY: tests-install



# ====================================================================================
# Development related commands
# ====================================================================================

sync-db: ## Development only: synchronize schema and reference data without restarting
	@if [ "$(APP_ENV)" != "dev" ]; then \
		echo "❌ make sync-db is reserved for APP_ENV=dev."; \
		echo "   Production schema/data synchronization is included in make update."; \
		exit 2; \
	fi
	@echo "Synchronizing database schema and datasets with DbAdmin..."
	@bash -c 'source bin/update-journal.sh; update_maintenance_lock || exit $$?; exec docker compose "$$@" exec -T rust-backend galaris-backend dbadmin synchronize --python-coexist --mode development' bash $(COMPOSE_FILES)
.PHONY: sync-db

generate-accessors: ## Development only: regenerate client accessors from the Rust declarations
	@test "$(APP_ENV)" = dev || { echo "make generate-accessors is reserved for APP_ENV=dev."; exit 2; }
	@bash bin/generate-accessors.sh $(COMPOSE_FILES)
.PHONY: generate-accessors

rebuild-source-memory: ## Rebuild Agent/Goal memory projections (ARGS='--all|--recreate --provider native')
	docker compose $(COMPOSE_FILES) exec -T rust-backend galaris-backend memory rebuild-source-memory $(ARGS)
.PHONY: rebuild-source-memory

rebuild-messenger-contacts: ## Rebuild private contact memories from the Messenger journal
	docker compose $(COMPOSE_FILES) exec -T rust-backend galaris-backend rebuild-messenger-contacts
.PHONY: rebuild-messenger-contacts

rebuild-memory-index: ## Queue semantic memory index rebuilds (ARGS='--all')
	docker compose $(COMPOSE_FILES) exec -T rust-backend galaris-backend memory rebuild-memory-index $(ARGS)
.PHONY: rebuild-memory-index

rebuild-memory-links: ## Reconcile derived memory links (ARGS='--item-id UUID|--without-suggestions')
	docker compose $(COMPOSE_FILES) exec -T rust-backend galaris-backend memory rebuild-memory-links $(ARGS)
.PHONY: rebuild-memory-links



upgrade-deps-back: ## Update the Rust backend lockfile with the pinned build toolchain
	@image=$$(awk '$$1 == "FROM" && $$4 == "builder" {print $$2; exit}' back/Dockerfile); \
	test -n "$$image" || { echo "Missing Rust builder image."; exit 2; }; \
	docker run --rm --user "$$(id -u):$$(id -g)" -e CARGO_HOME=/tmp/cargo \
		-v "$$PWD/back:/build" -w /build "$$image" cargo update
.PHONY: upgrade-deps-back



upgrade-deps-front: ## Update frontend dependencies
	@echo "🔒 Updating frontend dependencies..."
	docker compose $(COMPOSE_FILES) exec frontend npm update
	docker compose $(COMPOSE_FILES) exec frontend npm install
.PHONY: upgrade-deps-front

desktop-deps: ## Generate/update the desktop dependency lock in Docker
	@bash bin/desktop.sh install
.PHONY: desktop-deps

desktop-build: ## Build the desktop launcher and Electron entrypoints in Docker
	@bash bin/desktop.sh build
.PHONY: desktop-build

desktop-package: ## Build Linux AppImage and Debian desktop packages in Docker
	@bash bin/desktop.sh package
.PHONY: desktop-package

desktop-package-windows: ## Build an unsigned Windows installer in Docker/Wine
	@bash bin/desktop.sh package-windows
.PHONY: desktop-package-windows

tests-desktop: ## Test desktop connections, persistence, isolation and updates in Docker
	@bash bin/desktop.sh test
.PHONY: tests-desktop



# ====================================================================================
# Test related commands
# ====================================================================================

project-context: ## Regenerate the deterministic code-derived project map
	@bash bin/documentation.sh generate
.PHONY: project-context


project-context-check: ## Check that the generated project map matches the code
	@bash bin/documentation.sh maps-check
.PHONY: project-context-check

docs-check: ## Verify generated maps and the bilingual agent documentation corpus
	@bash bin/documentation.sh check
.PHONY: docs-check

docs-prepare: ## Regenerate and verify documentation before validation or publication
	@bash bin/documentation.sh prepare
.PHONY: docs-prepare

docs-update: ## Development only: prepare docs and synchronize the live shared search index
	@if [ "$(APP_ENV)" != "dev" ]; then \
		echo "Use make docs-prepare in the source checkout, then the normal make update deployment."; exit 2; \
	fi
	@$(MAKE) docs-prepare
	@bash bin/refresh-documentation.sh $(COMPOSE_FILES)
.PHONY: docs-update


architecture-baseline: ## Update reviewed backend/frontend architecture debt baselines
	@bash bin/documentation.sh architecture-baseline
.PHONY: architecture-baseline


architecture-check: project-context-check ## Check project boundaries and documentation drift
	@echo "🏛️  Checking architecture contracts..."
	@bash bin/documentation.sh architecture-check
	@$(MAKE) tests-python ARGS='app/agent/tests/test_architecture.py tests/test_architecture_tooling.py tests/test_frontend_architecture_tooling.py'
.PHONY: architecture-check

# Keep positional pytest paths on the explicit reference command.
ifeq (tests-python,$(firstword $(MAKECMDGOALS)))
  PYTHON_TEST_PATHS := $(filter %.py app/% core/% bridge/% tests/%,$(wordlist 2,$(words $(MAKECMDGOALS)),$(MAKECMDGOALS)))
  ifneq ($(strip $(PYTHON_TEST_PATHS)),)
    $(eval $(PYTHON_TEST_PATHS):;@:)
  endif
endif

typecheck-python: ## Check the historical Python reference with Pyright
	docker compose $(COMPOSE_REFERENCE) run --rm --no-deps -T --entrypoint sh backend -c 'python -m pyright'
.PHONY: typecheck-python

typecheck: ## Check Rust and frontend types, frontend tests and translations
	@bash bin/check-rust.sh check
	@echo "🔎 Frontend type checking (vue-tsc)..."
	docker compose $(COMPOSE_FILES) exec frontend npm run type-check
	@echo "🧪 Frontend unit tests..."
	docker compose $(COMPOSE_FILES) exec frontend npm test
	@echo "🌐 Frontend translation catalog checking..."
	docker compose $(COMPOSE_FILES) exec frontend npm run i18n-check
.PHONY: typecheck



tests-python: ## Test the historical Python reference in isolated PostgreSQL (ARGS or pytest paths)
	@bash bin/test-back.sh $(TEST_ARGS_BACK) $(PYTHON_TEST_PATHS) $(ARGS)
.PHONY: tests-python

tests: tests-rust ## Run the Rust backend tests (ARGS accepts a test name or suite flag)
.PHONY: tests

# Load the whole runner before the tests start so concurrent edits cannot move Bash's file position.
tests-rust: ## Test the Rust backend with an independent, disposable PostgreSQL instance
	@bash -c 'source "$$0"' bin/test-back-rust.sh "$$ARGS"
.PHONY: tests-rust

tests-rust-dbadmin: ## Test Rust DbAdmin and its integration with the backend on disposable PostgreSQL
	@bash -o pipefail -c 'source "$$0" --dbadmin 2>&1 | awk -f bin/bound-rust-test-output.awk' bin/test-back-rust.sh
.PHONY: tests-rust-dbadmin

tests-rust-upgrade: ## Rehearse a populated Python-to-Rust upgrade using RUST_DBADMIN_LEGACY_IMAGE
	@bash -c 'source "$$0"' bin/test-back-rust.sh --upgrade
.PHONY: tests-rust-upgrade


tests-rust-document: ## Qualify the Rust Document HTTP journeys against disposable PostgreSQL
	@bash -c 'source "$$0"' bin/test-back-rust.sh --document
.PHONY: tests-rust-document

tests-rust-agent: ## Test Rust agent inference, Chat, and Claude Agent with synthetic providers
	@bash -c 'source "$$0"' bin/test-back-rust.sh --agentic
.PHONY: tests-rust-agent

tests-rust-work: ## Test the Rust Work domain against disposable PostgreSQL
	@bash -c 'source "$$0"' bin/test-back-rust.sh --work
.PHONY: tests-rust-work

tests-rust-project: ## Test project tasks and access rules against disposable PostgreSQL
	@bash -c 'source "$$0"' bin/test-back-rust.sh --project
.PHONY: tests-rust-project

tests-rust-memory: ## Qualify Rust Memory library reads and retrieval on disposable PostgreSQL
	@bash -c 'source "$$0"' bin/test-back-rust.sh --memory
.PHONY: tests-rust-memory

tests-rust-calendar: ## Test the Rust Calendar, its connections and its synchronization against disposable PostgreSQL
	@bash -c 'source "$$0"' bin/test-back-rust.sh --calendar
.PHONY: tests-rust-calendar

tests-rust-console: ## Qualify the Rust Console transport against an isolated OpenSSH server
	docker build --target console-tests \
		--build-context skills_source=./back/assets/system_skills \
		--build-context service_catalog_source=./back/assets/service_catalog \
		--build-context galaris_exec_source=./galaris-exec -f back/Dockerfile back
.PHONY: tests-rust-console
tests-rust-console-admin: ## Qualify Rust Console administration with isolated PostgreSQL and the SSH executor
	@bash -c 'source "$$0"' bin/test-back-rust.sh --console-admin
.PHONY: tests-rust-console-admin

tests-rust-checkout: ## Qualify Chat Deep with PostgreSQL, OpenSSH and the pinned Claude Agent CLI
	@bash -c 'source "$$0"' bin/test-back-rust.sh --checkout
.PHONY: tests-rust-checkout

tests-rust-auth: ## Test the Rust account and session HTTP journeys on disposable PostgreSQL
	@bash -c 'source "$$0"' bin/test-back-rust.sh --auth
.PHONY: tests-rust-auth

tests-inference-parity: ## Compare Python and Rust inference against synthetic providers
	@bash bin/test-agent-inference-parity.sh
.PHONY: tests-inference-parity

rust-migration-status: ## Report the Rust/Python footprint and functional progress by module
	@bash bin/rust-migration-status.sh
.PHONY: rust-migration-status

PROCESS_TEST_PATHS := app/process/tests app/lab/tests bridge/n8n/tests \
	app/chat/tests/test_attachment_http.py \
	app/conversation/tests/test_direct_process_inputs.py \
	app/conversation/tests/test_process_admission.py \
	app/conversation/tests/test_process_input_performance.py \
	app/conversation/tests/test_process_input_provenance.py \
	app/conversation/tests/test_process_input_reliability.py \
	app/conversation/tests/test_process_inputs.py \
	app/conversation/tests/test_process_outputs.py \
	app/conversation/tests/test_process_start_events.py \
	app/conversation/tests/test_work_admission.py \
	app/conversation/tests/test_work_objective.py \
	app/goal/tests/test_goal_runner.py app/work/tests/test_operational_state.py

tests-processes: ## Run the Process, Lab, launch and editor qualification suites
	@$(MAKE) tests-python TEST_ARGS_BACK= ARGS='$(PROCESS_TEST_PATHS)'
	@$(MAKE) tests-front-components ARGS='native-processes.spec.mjs process-loading.spec.mjs process-references.spec.mjs'
.PHONY: tests-processes

tests-processes-e2e: ## Run Process journeys against a full isolated application in all supported browsers
	@$(MAKE) tests-e2e ARGS='native-processes.spec.mjs process-catalogue.spec.mjs process-document-references.spec.mjs $(ARGS)'
.PHONY: tests-processes-e2e

qualify-process-python: ## Qualify isolation, physical stop, the MCP/REST broker and endurance on a dedicated TLS runner
	@bash -c 'test -n "$$PROCESS_PYTHON_RUNNER_URL" && test -n "$$PROCESS_PYTHON_RUNNER_TOKEN" || { echo "Set PROCESS_PYTHON_RUNNER_URL and PROCESS_PYTHON_RUNNER_TOKEN for the dedicated test VM" >&2; exit 2; }'
	@QUALIFY_PROCESS_PYTHON=1 bash bin/test-back.sh app/process/tests/test_native_bpmn.py app/process/tests/test_python_runner_endurance.py -k 'dedicated'
.PHONY: qualify-process-python

qualify-process-n8n: ## Qualify REST effect recovery against a disposable n8n Data Tables API
	@BACKEND_TEST_N8N=1 bash bin/test-back.sh app/process/tests/test_native_bpmn.py -k 'reconciles_n8n_insert'
.PHONY: qualify-process-n8n

tests-samba: ## Verify the SMB bridge against an isolated Samba server and PostgreSQL
	@BACKEND_TEST_SAMBA=1 bash bin/test-back.sh bridge/samba/tests app/file_share/tests
.PHONY: tests-samba

tests-recovery: ## Verify durable tool receipts, SSH crash recovery, retries and attempt ownership
	@$(MAKE) tests-python TEST_ARGS_BACK= ARGS='app/harness/tests app/console/tests app/work/tests/test_agent_run_trace.py app/work/tests/test_work_service.py app/work/tests/test_scheduler.py app/agent/tests/test_facade.py app/agent/tests/test_action_guard.py app/services/tests'
.PHONY: tests-recovery

tests-harness-contracts: ## Qualify the Harness boundary, concrete adapters and durable Work integration
	@$(MAKE) tests-python TEST_ARGS_BACK= ARGS='app/agent/tests app/harness/tests app/harnesses/tests app/services/tests app/image/tests/test_image_mcp.py app/work/tests/test_scheduler.py app/work/tests/test_agent_run_trace.py app/work/tests/test_work_service.py tests/test_harness_boundaries.py tests/test_driver_conformance.py'
.PHONY: tests-harness-contracts

tests-embedded-harness-image: ## Run Claude, Pydantic and a routing rollback on an exact local backend image
	@bash bin/test-embedded-harness-image.sh
.PHONY: tests-embedded-harness-image

tests-providers: ## Verify provider parameter contracts without external subscriptions or API calls
	@PYTEST_ADDOPTS= $(MAKE) tests-python TEST_ARGS_BACK= ARGS='tests/test_provider_parameters.py tests/test_provider_catalog.py tests/test_pydantic_ai_internal_model.py tests/test_codex_provider.py tests/test_llm_call_trace.py app/llm/tests/test_structured_service.py app/conversation/tests/test_work_objective.py app/conversation/tests/test_work_admission.py app/conversation/tests/test_service.py --junitxml=/repo/artifacts/provider-contracts.xml'
.PHONY: tests-providers

tests-load: ## Exercise mixed local WebRTC, HTTP and file load with a sustained lease heartbeat
	MIXED_LOAD_SECONDS=60 $(MAKE) tests-python ARGS='tests/test_durable_concurrency.py -k buffered_saturation -s'
.PHONY: tests-load


tests-browser: ## Run isolated browser executor unit tests
	@echo "🌐 Browser executor tests..."
	docker compose $(COMPOSE_FILES) run --rm --no-deps \
		-v $(CURDIR)/browser-executor:/opt/galaris-browser/source:ro \
		-w /opt/galaris-browser/source browser-executor npm test
.PHONY: tests-browser

tests-executor: ## Test SSH registry concurrency and real Unix peer permissions in isolation
	@bash bin/test-ssh-executor.sh
.PHONY: tests-executor


tests-e2e: ## Run browser workflows and PWA updates in a fully isolated stack
	@bash bin/test-e2e.sh $(ARGS)
.PHONY: tests-e2e

agent-team-pilot: ## Prepare or run one isolated real-agent collaboration qualification
	@bash bin/agent-team-pilot.sh $(ARGS)
.PHONY: agent-team-pilot

tests-front-tooling: ## Verify that the TypeScript gate rejects invalid application and build code
	docker compose $(COMPOSE_FILES) exec -T frontend npm run test:tooling
.PHONY: tests-front-tooling

tests-front-components: ## Exercise actual Vue/Quasar components in an isolated browser
	@bash bin/test-front-components.sh $(ARGS)
.PHONY: tests-front-components

tests-document-formats: ## Qualify document formats, common workflows, imports, previews and exports
	@$(MAKE) tests-python ARGS='app/document/tests app/dataset/tests app/file_share/tests/test_pdf_export.py app/file_share/tests/test_document_import_http.py app/file_share/tests/test_resource_service.py app/file_share/tests/test_mcp_paths.py app/file_share/tests/test_managed_http.py app/process/tests/test_typed_values.py app/process/tests/test_input_preparation_contract.py'
	@$(MAKE) tests-front-components ARGS='document-formats.spec.mjs typed-documents.spec.mjs dataset-documents.spec.mjs document-print.spec.mjs attachment-previews.spec.mjs --project chromium'
.PHONY: tests-document-formats

tests-code: ## Qualify IDE confinement and Git using a synthetic SSH forge
	@bash bin/test-code.sh
.PHONY: tests-code

tests-code-browser: ## Exercise actual code-server and a prepared external Console
	@bash bin/test-code-browser.sh
.PHONY: tests-code-browser

tests-focus-gates: ## Prove both Playwright configurations reject focused tests
	@bash bin/test-focus-gates.sh
.PHONY: tests-focus-gates

validate: ## Validate a frozen local snapshot without a CI server or development stack
	@bash bin/validate.sh
.PHONY: validate

validate-stability: ## Full validation with three E2E repetitions per browser
	@VALIDATION_TIMEOUT_SECONDS=$${VALIDATION_TIMEOUT_SECONDS:-14400} VALIDATION_E2E_REPEATS=3 bash bin/validate.sh
.PHONY: validate-stability

tests-validation-source: ## Prove local validation preserves and fingerprints uncommitted changes
	@bash bin/test-validation-source.sh
.PHONY: tests-validation-source

tests-e2e-orchestration: ## Prove browser stacks stay isolated and propagate failures and cancellation
	@bash bin/test-e2e-orchestration.sh
.PHONY: tests-e2e-orchestration

quality: typecheck lint format-check typecheck-python lint-python format-check-python tests-front-tooling tests-focus-gates tests-front-components tests-browser tests-executor tests-code tests-code-browser architecture-check tests-providers tests-coverage tests-mutations tests-e2e ## Run the complete local quality gate
	@$(MAKE) regression-check
.PHONY: quality

security-check: ## Scan versioned dependencies, secrets and security-sensitive code
	@bash bin/security-check.sh
.PHONY: security-check

dependencies-audit: export IMAGES := $(IMAGES)
dependencies-audit: export FAIL_ON := $(or $(FAIL_ON),HIGH)
dependencies-audit: export ALL_VERSIONS := $(ALL_VERSIONS)
dependencies-audit: export REFRESH_VERSIONS := $(REFRESH_VERSIONS)
dependencies-audit: ## Report vulnerabilities and published versions across all dependency projects (optional IMAGES, FAIL_ON)
	@bash bin/dependencies-audit.sh
.PHONY: dependencies-audit

tests-dependencies-audit: ## Verify dependency discovery, complete reports and scanner/registry failure handling
	@bash bin/dependencies-audit.sh --test
	@bash bin/test-dependencies-audit.sh
.PHONY: tests-dependencies-audit

release-check: ## Require exact-commit Security CI and fresh source security before publication
	@bash bin/check-release.sh
.PHONY: release-check

tests-release-check: ## Prove publication blocks failed, missing or stale evidence without publishing
	@bash bin/test-release-check.sh
.PHONY: tests-release-check

tests-restore: ## Rehearse database, files and encryption-key restoration in isolation
	@bash bin/test-restore.sh
.PHONY: tests-restore

tests-backup: ## Exercise make save/restore with synthetic data and real isolated Docker/PostgreSQL
	@bash bin/test-backup.sh
.PHONY: tests-backup

tests-upgrade: ## Rehearse explicit UPGRADE_PREVIOUS_IMAGE or UPGRADE_FROM on isolated data
	@bash bin/test-upgrade.sh
.PHONY: tests-upgrade

build-release: ## Build/export immutable images from RELEASE_REF (default committed HEAD)
	@bash bin/build-release.sh
.PHONY: build-release

tests-release: ## Qualify the exact production images in RELEASE_DIR before promotion
	@bash bin/test-release.sh
.PHONY: tests-release

lint-python: ## Run Ruff on the historical Python reference
	docker compose $(COMPOSE_REFERENCE) run --rm --no-deps -T --entrypoint uv backend run --frozen ruff check app core bridge scripts main.py
.PHONY: lint-python

lint: ## Check the Rust backend with Clippy and lint the frontend
	@bash bin/check-rust.sh clippy
	docker compose $(COMPOSE_FILES) exec -T frontend npm run lint
.PHONY: lint

format-check-python: ## Check formatting of the historical Python reliability modules
	docker compose $(COMPOSE_REFERENCE) run --rm --no-deps -T --entrypoint python backend scripts/check_format.py --check
.PHONY: format-check-python

format-check: ## Check Rust formatting without changing sources
	@bash bin/check-rust.sh fmt
.PHONY: format-check

tests-coverage: ## Measure all backend sources once and enforce the existing critical floors
	@mkdir -p artifacts
	$(MAKE) tests-python ARGS='$(COVERAGE_TEST_ARGS) --cov --cov-config=coverage-all.ini --cov-branch --cov-report=term --cov-report=xml:/repo/artifacts/coverage-full.xml --junitxml=/repo/artifacts/backend-junit.xml'
	docker compose -f compose.test.yaml run --rm --no-deps backend python -m scripts.report_full_coverage
	$(MAKE) coverage-check
.PHONY: tests-coverage

coverage-check: ## Enforce reviewed critical domain floors and changed-branch coverage
	@bash bin/check-coverage.sh
.PHONY: coverage-check

tests-mutations: ## Check selected lifecycle mutations in disposable source copies
	@bash bin/test-back.sh --mutations
.PHONY: tests-mutations

regression-check: ## Verify regression test links against successful test and mutation reports
	docker compose -f compose.test.yaml run --rm --no-deps backend python scripts/check_regression_evidence.py
.PHONY: regression-check

qualify-lab: ## Start or compare budgeted Lab runs or verify a Process campaign (ARGS, LAB_ACCESS_TOKEN)
	docker compose -f compose.test.yaml run --rm --no-deps -e LAB_ACCESS_TOKEN backend python scripts/qualify_lab.py $(ARGS)

benchmark-operating-knowledge: ## Freeze or run paired operating-prompt benchmarks in dev (ARGS='--max-cost 5 [--run]')
	@bash bin/benchmark-operating-knowledge.sh $(COMPOSE_REFERENCE) -- $(ARGS)
.PHONY: benchmark-operating-knowledge

benchmark-embedded-harnesses: ## Compare paired Chat and Work cases in an isolated backend (ARGS, LAB_ACCESS_TOKEN)
	docker compose $(COMPOSE_REFERENCE) run --rm --no-deps -T -e LAB_ACCESS_TOKEN --entrypoint python backend scripts/benchmark_embedded_harnesses.py $(ARGS)
.PHONY: benchmark-embedded-harnesses

qualify-documents: ## Inventory private documents, run bounded profile trials, or check reviewed answers (ARGS)
	@mkdir -p artifacts/document-qualification
	docker compose $(COMPOSE_FILES) run --rm --no-deps -T --entrypoint python \
		-e DOCUMENT_QUALIFICATION_TOKEN \
		-v "$(CURDIR)/refs:/qualification/refs:ro" \
		-v "$(CURDIR)/artifacts/document-qualification:/qualification/results" \
		backend scripts/qualify_documents.py $(ARGS)
.PHONY: qualify-documents

qualify-document-rag: ## Run bounded real-agent RAG cases on disposable synthetic documents (ARGS)
	@bash bin/qualify-document-rag.sh $(COMPOSE_REFERENCE) -- $(ARGS)
.PHONY: qualify-document-rag
.PHONY: qualify-lab

qualify-matrix: ## Send synthetic text/file to an explicitly authorized Matrix test room (ARGS)
	docker compose -f compose.test.yaml run --rm --no-deps -e MATRIX_QUALIFICATION_SENDER_TOKEN -e MATRIX_QUALIFICATION_OBSERVER_TOKEN backend python scripts/qualify_matrix.py $(ARGS)
.PHONY: qualify-matrix
