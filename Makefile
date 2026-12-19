.DEFAULT_GOAL := help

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
export GALARIS_BACKUP_REPLACE := $(if $(filter command line,$(origin REPLACE)),$(REPLACE),0)
export GALARIS_BACKUP_INCLUDE_FILES := $(if $(filter command line,$(origin INCLUDE_FILES)),$(INCLUDE_FILES),0)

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
# Resolve storage overrides offline. The runtime overlay removes the volume descriptor.
COMPOSE_TOOLING := $(if $(wildcard compose.tools.yaml),-f compose.tools.yaml)
COMPOSE_FILES := -f compose.yaml $(COMPOSE_TOOLING)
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
COMPOSE_RUNTIME := $(COMPOSE_FILES)
INGRESS := frontend
ifneq ($(wildcard artifacts/online/compose.json),)
	COMPOSE_RUNTIME += -f compose.online.yaml -f artifacts/online/compose.json
	COMPOSE_STOP_FILES += -f compose.online.yaml -f artifacts/online/compose.json
ifneq ($(APP_ENV),dev)
	INGRESS := edge
endif
endif
# Pass the filter as one positional argument, even when it starts with a dash.
export GALARIS_COMPOSE_SERVICE := $(patsubst backend,back,$(strip $(SERVICE)))
COMPOSE_SERVICE = $(if $(GALARIS_COMPOSE_SERVICE),-- "$$GALARIS_COMPOSE_SERVICE")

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

# Only read command descriptions from the requested file, never from .env.
define SHOW_COMMANDS
	@awk -F ':.*## ' '/^##@ / { print "\n" substr($$0, 5) } /^[a-zA-Z0-9_-]+:.*## / { printf "  %-$(2)s %s\n", $$1, $$2 }' $(1)
endef

help: ## Show the application commands
	$(call SHOW_COMMANDS,Makefile,26)
ifneq ($(wildcard tooling/make/dev.mk),)
	@echo
	@echo "Development and tests: make help-dev"
endif
.PHONY: help

install: ## Prepare configuration and secrets for the first start
	@bash bin/install.sh
	@echo ""
	@echo "✅ Configuration ready."
	@echo "   1. Review .env: APP_HOST is the public address; adjust APP_ENV and TZ as needed. Keep the generated secrets."
	@echo "   2. If needed, edit compose.override.yaml for host ports, volumes and networks. Keep its frontend port consistent with APP_HOST."
	@echo "   3. Run make start to start Galaris and wait for readiness. The first start builds the images automatically."
.PHONY: install

start: ## Start Galaris and initialize a new installation if needed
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

stop: ## Stop containers without removing them
	@echo "🛑 Stopping containers..."
	docker compose $(COMPOSE_STOP_FILES) stop
.PHONY: stop

update: ## Update a running site online or refuse an incompatible change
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

log: ## Follow all logs or filter by SERVICE=back (shortcut: make logs-back)
	docker compose $(COMPOSE_RUNTIME) logs -f $(COMPOSE_SERVICE)

logs-back: COMPOSE_SERVICE := -- back
logs-back: log
.PHONY: log logs-back

health: ## Check API readiness, PostgreSQL and background workers through the entry point
	@bash bin/health.sh $(INGRESS) $(COMPOSE_RUNTIME)
.PHONY: health

restart: ## Stop and start Galaris
	@echo "🔄 Restarting containers..."
	$(MAKE) stop
	$(MAKE) start
.PHONY: restart

uninstall: ## Remove the installation and prompt before deleting data
	$(STOP_UNUSED_SERVICES)
	@bash bin/uninstall.sh $(if $(filter FORCE,$(MAKECMDGOALS)),--yes) $(COMPOSE_STOP_FILES)
.PHONY: uninstall

FORCE:
	@$(if $(filter uninstall,$(MAKECMDGOALS)),:,echo "Use make uninstall FORCE."; exit 2)
.PHONY: FORCE

save: ## Save PostgreSQL and data (INCLUDE_FILES=1 adds data/files, FILE=<archive>)
	@bash bin/backup.sh save $(COMPOSE_FILES)
.PHONY: save

restore: ## Restore offline (FILE=<archive>, INCLUDE_FILES=1 for full archives, REPLACE=1 to confirm)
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

##@ Maintenance

rebuild-source-memory: ## Repair source projections (ARGS='--all' to refresh all, '--recreate' to replace UUIDs)
rebuild-memory-index: ## Queue semantic indexing (ARGS='--all' to force a full rebuild)
rebuild-memory-links: ## Reconcile memory links (optional ARGS='--item-id UUID' or '--without-suggestions')
rebuild-messenger-contacts: ## Rebuild contact memories from the Messenger journal

REBUILD_COMMANDS := rebuild-source-memory rebuild-memory-index rebuild-memory-links rebuild-messenger-contacts
.PHONY: $(REBUILD_COMMANDS)
$(REBUILD_COMMANDS):
	@set -f; bash bin/maintenance.sh "$@" $$ARGS

# The application lifecycle also works in a distribution without development tooling.
-include tooling/make/dev.mk
