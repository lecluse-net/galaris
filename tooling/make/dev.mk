# Developer tooling is separate from the application lifecycle.
help-dev:
	$(call SHOW_COMMANDS,tooling/make/dev.mk,30)
.PHONY: help-dev

##@ Development and diagnostics

build: ## Build current images with cache without changing containers
	@test -f .env || { echo "Run make install and configure .env first."; exit 2; }
	docker compose $(COMPOSE_FILES) build
.PHONY: build

status: ## Display container status (optional SERVICE=back|browser-executor|...)
	docker compose $(COMPOSE_RUNTIME) ps $(COMPOSE_SERVICE)
.PHONY: status

restart-service: ## Restart one service without rebuilding (SERVICE=back|browser-executor|...)
	@test -n "$$GALARIS_COMPOSE_SERVICE" || { echo "Usage: make restart-service SERVICE=<service>"; exit 2; }
	docker compose $(COMPOSE_RUNTIME) restart $(COMPOSE_SERVICE)
.PHONY: restart-service

sync-db: ## Development only: synchronize schema and reference data without restarting
	@if [ "$(APP_ENV)" != "dev" ]; then \
		echo "❌ make sync-db is reserved for APP_ENV=dev."; \
		echo "   Migrations require make update on a stopped installation."; \
		exit 2; \
	fi
	@echo "Synchronizing database schema and datasets with DbAdmin..."
	@bash -c 'source bin/update-journal.sh; update_maintenance_lock || exit $$?; exec docker compose "$$@" exec -T back galaris-backend dbadmin synchronize --mode development' bash $(COMPOSE_FILES)
.PHONY: sync-db

generate-accessors: ## Development only: regenerate client accessors from the Rust declarations
	@test "$(APP_ENV)" = dev || { echo "make generate-accessors is reserved for APP_ENV=dev."; exit 2; }
	@bash bin/generate-accessors.sh $(COMPOSE_FILES)
.PHONY: generate-accessors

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

##@ Documentation and architecture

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

architecture-baseline: ## Update reviewed frontend architecture debt baselines
	@bash bin/documentation.sh architecture-baseline
.PHONY: architecture-baseline

architecture-check: project-context-check ## Check project boundaries and documentation drift
	@echo "🏛️  Checking architecture contracts..."
	@bash bin/documentation.sh architecture-check
.PHONY: architecture-check

##@ Installation and deployment tests

tests-update: ## Verify installation and development/production updates without changing the running stack
	@bash bin/test-update.sh
	@bash bin/test-update-git.sh
	@bash bin/test-update-source.sh
	@bash bin/test-initialize.sh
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

##@ Server and application tests

typecheck: ## Check Rust and frontend types, frontend tests and translations
	@bash bin/check-rust.sh check
	@echo "🔎 Frontend type checking (vue-tsc)..."
	docker compose $(COMPOSE_FILES) exec frontend npm run type-check
	@echo "🧪 Frontend unit tests..."
	docker compose $(COMPOSE_FILES) exec frontend npm test
	@echo "🌐 Frontend translation catalog checking..."
	docker compose $(COMPOSE_FILES) exec frontend npm run i18n-check
.PHONY: typecheck

tests: tests-rust ## Run the Rust backend tests (ARGS accepts a test name or suite flag)
.PHONY: tests

# Load the whole runner before the tests start so concurrent edits cannot move Bash's file position.
tests-rust: ## Test the Rust server with disposable PostgreSQL (optional MODULE and ARGS)
	@if [ -n "$$MODULE" ]; then bash bin/test-rust-module.sh --server; else bash -c 'source "$$0"' bin/test-back.sh "$$ARGS"; fi
.PHONY: tests-rust

tests-rust-module: ## Run Rust module tests (MODULE=app/connection, optional ARGS filter), or workspace library units without MODULE
	@bash bin/test-rust-module.sh
.PHONY: tests-rust-module

tests-rust-quick: ## Check Rust suite selection and critical regressions on disposable PostgreSQL
	@bash -c 'source "$$0"' bin/test-back.sh --quick
.PHONY: tests-rust-quick

tests-rust-coverage: ## Measure Rust line coverage for quick checks, ARGS=--main or a test filter
	@bash -c 'source "$$0"' bin/test-back.sh --coverage "$$ARGS"
.PHONY: tests-rust-coverage

tests-rust-dbadmin: ## Test Rust DbAdmin and its integration with the backend on disposable PostgreSQL
	@bash -o pipefail -c 'source "$$0" --dbadmin 2>&1 | awk -f bin/bound-rust-test-output.awk' bin/test-back.sh
.PHONY: tests-rust-dbadmin

tests-rust-upgrade: ## Verify native convergence on populated data and encrypted credentials
	@bash -c 'source "$$0"' bin/test-back.sh --upgrade
.PHONY: tests-rust-upgrade

tests-rust-document: ## Qualify the Rust Document HTTP journeys against disposable PostgreSQL
	@bash -c 'source "$$0"' bin/test-back.sh --document
.PHONY: tests-rust-document

tests-rust-agent: ## Test Rust agent inference, Chat, and Claude Agent with synthetic providers
	@bash -c 'source "$$0"' bin/test-back.sh --agentic
.PHONY: tests-rust-agent

tests-rust-work: ## Test the Rust Work domain against disposable PostgreSQL
	@bash -c 'source "$$0"' bin/test-back.sh --work
.PHONY: tests-rust-work

tests-rust-project: ## Test project tasks and access rules against disposable PostgreSQL
	@bash -c 'source "$$0"' bin/test-back.sh --project
.PHONY: tests-rust-project

tests-rust-memory: ## Qualify Rust Memory library reads and retrieval on disposable PostgreSQL
	@bash -c 'source "$$0"' bin/test-back.sh --memory
.PHONY: tests-rust-memory

tests-rust-calendar: ## Test the Rust Calendar, its connections and its synchronization against disposable PostgreSQL
	@bash -c 'source "$$0"' bin/test-back.sh --calendar
.PHONY: tests-rust-calendar

tests-rust-console: ## Qualify the Rust Console transport against an isolated OpenSSH server
	docker build --target console-tests \
		--build-context skills_source=./back/assets/system_skills \
		--build-context service_catalog_source=./back/assets/service_catalog \
		--build-context galaris_exec_source=./galaris-exec -f back/Dockerfile back
.PHONY: tests-rust-console

tests-rust-console-admin: ## Qualify Rust Console administration with isolated PostgreSQL and the SSH executor
	@bash -c 'source "$$0"' bin/test-back.sh --console-admin
.PHONY: tests-rust-console-admin

tests-rust-checkout: ## Qualify Work Console and Chat Deep with PostgreSQL, OpenSSH and the pinned Claude Agent CLI
	@bash -c 'source "$$0"' bin/test-back.sh --checkout
.PHONY: tests-rust-checkout

tests-rust-auth: ## Test the Rust account and session HTTP journeys on disposable PostgreSQL
	@bash -c 'source "$$0"' bin/test-back.sh --auth
.PHONY: tests-rust-auth

tests-rust-auth-http: ## Exercise Rust HTTP, Socket.IO and legacy credential migration with disposable services
	@bash -c 'source "$$0"' bin/test-back.sh --auth-http
.PHONY: tests-rust-auth-http

tests-process-sandbox: ## Exercise the standalone CPython sandbox with synthetic data
	@bash bin/test-process-sandbox.sh
.PHONY: tests-process-sandbox

tests-process-python: tests-process-sandbox ## Run process Python activities through Rust, a TLS test peer and a disposable sandbox
	@bash -c 'source "$$0"' bin/test-back.sh --process-python
.PHONY: tests-process-python

qualify-process-python: ## Run 112 synthetic calculations on an explicitly configured dedicated TLS test runner
	@bash bin/qualify-process-python.sh
.PHONY: qualify-process-python

tests-processes: tests-process-python ## Run Process sandbox, Rust tests and process editor components
	@$(MAKE) tests-rust ARGS=process
	@$(MAKE) tests-front-components ARGS='native-processes.spec.mjs process-loading.spec.mjs process-references.spec.mjs'
.PHONY: tests-processes

tests-processes-e2e: ## Run Process journeys against a full isolated application in all supported browsers
	@$(MAKE) tests-e2e ARGS='process-inputs.spec.mjs native-processes.spec.mjs process-catalogue.spec.mjs process-document-references.spec.mjs $(ARGS)'
.PHONY: tests-processes-e2e

tests-process-journeys: ## Run current process journeys, with isolated Chat, Work, decisions and calculations
	@$(MAKE) tests-processes-e2e ARGS='--grep @process-journey $(ARGS)'
.PHONY: tests-process-journeys

tests-recovery: ## Exercise the Rust Work suite, including recovery
	@$(MAKE) tests-rust-work
.PHONY: tests-recovery

tests-harness-contracts: ## Run the native Rust agent integration suite
	@$(MAKE) tests-rust-agent
.PHONY: tests-harness-contracts

tests-providers: ## Exercise Rust agent inference with synthetic providers
	@$(MAKE) tests-rust-agent
.PHONY: tests-providers

##@ Browser, desktop and executor tests

build-desktop: ## Build the local Linux Desktop executable in Docker
	@bash bin/desktop.sh build-local
.PHONY: build-desktop

start-desktop: ## Launch the last local Linux Desktop build without compiling
	@bash bin/desktop.sh run
.PHONY: start-desktop

tests-desktop: ## Test desktop connections, persistence, isolation and updates in Docker
	@bash bin/desktop.sh test
.PHONY: tests-desktop

tests-browser: ## Run isolated browser executor unit tests
	@echo "🌐 Browser executor tests..."
	docker compose $(COMPOSE_FILES) run --rm --no-deps \
		-v $(CURDIR)/browser-executor:/opt/galaris-browser/source:ro \
		-w /opt/galaris-browser/source browser-executor node --test
.PHONY: tests-browser

tests-executor: ## Test SSH registry concurrency and real Unix peer permissions in isolation
	@bash bin/test-ssh-executor.sh
.PHONY: tests-executor

tests-e2e: ## Run browser journeys on isolated Rust stacks, optionally pinned by RELEASE_DIR
	@bash bin/test-e2e.sh $(ARGS)
.PHONY: tests-e2e

tests-front-tooling: ## Verify that the TypeScript gate rejects invalid application and build code
	docker compose $(COMPOSE_FILES) exec -T frontend npm run test:tooling
.PHONY: tests-front-tooling

tests-front-components: ## Exercise actual Vue/Quasar components in an isolated browser
	@bash bin/test-front-components.sh $(ARGS)
.PHONY: tests-front-components

tests-document-formats: ## Qualify document formats, common workflows, imports, previews and exports
	@$(MAKE) tests-rust-document
	@$(MAKE) tests-front-components ARGS='document-formats.spec.mjs typed-documents.spec.mjs dataset-documents.spec.mjs document-print.spec.mjs attachment-previews.spec.mjs --project chromium'
.PHONY: tests-document-formats

tests-code: ## Qualify IDE confinement and Git using a synthetic SSH forge
	@bash bin/test-code.sh
.PHONY: tests-code

tests-code-browser: ## Exercise the IDE in a disposable code-server environment
	@bash bin/test-code-browser.sh
.PHONY: tests-code-browser

tests-focus-gates: ## Prove both Playwright configurations reject focused tests
	@bash bin/test-focus-gates.sh
.PHONY: tests-focus-gates

##@ Quality, security and release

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

quality: typecheck lint format-check tests-rust tests-front-tooling tests-focus-gates tests-front-components tests-browser tests-executor tests-code tests-code-browser architecture-check tests-providers tests-rust-work tests-rust-document tests-e2e ## Run the complete local quality gate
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

tests-restore: ## Rehearse a Rust API restore (optional local RESTORE_TEST_IMAGE)
	@bash bin/test-restore.sh
.PHONY: tests-restore

tests-backup: ## Exercise make save/restore with synthetic data and real isolated Docker/PostgreSQL
	@bash bin/test-backup.sh
.PHONY: tests-backup

tests-upgrade: ## Rehearse UPGRADE_FROM or UPGRADE_PREVIOUS_RUST_IMAGE
	@bash bin/test-upgrade.sh
.PHONY: tests-upgrade

build-release: ## Build/export immutable images from RELEASE_REF (default committed HEAD)
	@bash bin/build-release.sh
.PHONY: build-release

tests-release: ## Qualify the exact production images in RELEASE_DIR before promotion
	@bash bin/test-release.sh
.PHONY: tests-release

lint: ## Check the Rust backend with Clippy and lint the frontend
	@bash bin/check-rust.sh clippy
	docker compose $(COMPOSE_FILES) exec -T frontend npm run lint
.PHONY: lint

format-check: ## Check Rust formatting without changing sources
	@bash bin/check-rust.sh fmt
.PHONY: format-check

##@ Benchmarks and qualifications

memory-benchmark: ## Generate, validate or score an entirely synthetic memory recall corpus (ARGS)
	@bash bin/memory-benchmark.sh $(ARGS)
.PHONY: memory-benchmark
