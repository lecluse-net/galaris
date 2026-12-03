<p align="right"><strong>Français</strong> · <a href="../../../en/architecture/generated/project-map.md">English</a></p>

# Cartographie générée de Galaris

> Généré par `back/scripts/project_context.py`. Ne pas modifier à la main.

Cette vue est un index statique du code, pas une spécification métier. Les contrats et
tests restent l’autorité sur le comportement.

## Résumé

- 80 modules backend déclarés ;
- 41 modules frontend déclarés ;
- 685 arêtes de dépendance backend ;
- 230 arêtes de dépendance frontend ;
- 311 arêtes entre domaines `app`/`bridge` ;
- 30 paires de domaines directement bidirectionnelles ;
- 1 composantes fortement connexes ;
- 0 paires frontend directement bidirectionnelles ;
- 870 handlers HTTP/WebSocket détectés ;
- 223 tables SQLAlchemy détectées ;
- 290 outils MCP natifs détectés ;
- 61 pages Vue détectées.

## Modules backend

| Module | Couche | Conditionnel | Existe | Capacités |
|---|---|---:|---:|---|
| `core.user` | core | non | oui | `i18n/`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `core.team` | core | non | oui | `contracts.py`, `models.py`, `privileges.catalog`, `router.py`, `tests/` |
| `core.authorize` | core | non | oui | `i18n/`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `core.params` | core | non | oui | `i18n/`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `core.dbadmin` | core | non | oui | `contracts.py`, `models.py`, `tests/` |
| `core.storage` | core | non | oui | `models.py`, `tests/` |
| `app.incident` | app | non | oui | `contracts.py`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.services` | app | non | oui | `contracts.py`, `facade.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.plugin` | app | non | oui | `contracts.py`, `facade.py`, `models.py`, `privileges.catalog`, `router.py`, `tests/` |
| `app.documentation` | app | non | oui | `contracts.py`, `facade.py`, `models.py`, `tests/` |
| `app.agent` | app | non | oui | `contracts.py`, `facade.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.share` | app | non | oui | `contracts.py`, `models.py`, `tests/` |
| `app.harness` | app | non | oui | `contracts.py`, `facade.py`, `router.py`, `schemas.py`, `tests/` |
| `app.harnesses` | app | non | oui | `contracts.py`, `facade.py`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.connection` | app | non | oui | `facade.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.calendar` | app | non | oui | `contracts.py`, `facade.py`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.skill` | app | non | oui | `contracts.py`, `i18n/`, `interface.py`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.webhook` | app | non | oui | `i18n/`, `router.py`, `schemas.py`, `tests/` |
| `app.llm` | app | non | oui | `contracts.py`, `facade.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.topic` | app | non | oui | `i18n/`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.document` | app | non | oui | `contracts.py`, `facade.py`, `i18n/`, `interface.py`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.memory` | app | non | oui | `contracts.py`, `facade.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.contact` | app | non | oui | `contracts.py`, `facade.py`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.dream` | app | non | oui | `contracts.py`, `i18n/`, `interface.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.task` | app | non | oui | `facade.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.goal` | app | non | oui | `facade.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.dashboard` | app | non | oui | `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.lab` | app | non | oui | `contracts.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.messenger` | app | non | oui | `contracts.py`, `facade.py`, `i18n/`, `interface.py`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.chat` | app | non | oui | `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.conversation` | app | non | oui | `contracts.py`, `facade.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.browser` | app | non | oui | `facade.py`, `i18n/`, `mcp.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.image` | app | non | oui | `i18n/`, `mcp.py`, `router.py`, `schemas.py`, `tests/` |
| `app.audio` | app | non | oui | `i18n/`, `mcp.py`, `privileges.catalog`, `tests/` |
| `app.onboarding` | app | non | oui | `router.py`, `schemas.py`, `tests/` |
| `app.voice` | app | non | oui | `facade.py`, `i18n/`, `interface.py`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.file_share` | app | non | oui | `facade.py`, `i18n/`, `interface.py`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `tests/` |
| `app.dataset` | app | non | oui | `contracts.py`, `facade.py`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `tests/` |
| `app.console` | app | non | oui | `contracts.py`, `i18n/`, `mcp.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.code` | app | non | oui | `contracts.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.process` | app | non | oui | `facade.py`, `i18n/`, `interface.py`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `app.multimedia` | app | non | oui | `mcp.py`, `models.py`, `router.py`, `tests/` |
| `app.mcp` | app | non | oui | `i18n/`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `bridge.harness` | bridge | non | oui | `i18n/`, `router.py`, `tests/` |
| `bridge.claude_agent` | bridge | non | oui | `tests/` |
| `bridge.codex` | bridge | non | oui | `router.py`, `tests/` |
| `bridge.deepseek_harness` | bridge | non | oui | `tests/` |
| `bridge.n8n` | bridge | non | oui | `router.py`, `schemas.py`, `tests/` |
| `bridge.code_server` | bridge | non | oui | — |
| `bridge.mail` | bridge | non | oui | `contracts.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.catalog`, `router.py`, `schemas.py`, `tests/` |
| `bridge.calendar` | bridge | non | oui | — |
| `bridge.hermes` | bridge | non | oui | `i18n/`, `models.py`, `router.py`, `schemas.py`, `tests/` |
| `bridge.one_bot` | bridge | non | oui | `router.py`, `tests/` |
| `bridge.matrix` | bridge | non | oui | `router.py`, `schemas.py`, `tests/` |
| `bridge.nextcloud` | bridge | non | oui | `router.py`, `tests/` |
| `bridge.samba` | bridge | non | oui | `tests/` |
| `bridge.telegram` | bridge | non | oui | `router.py`, `schemas.py`, `tests/` |
| `bridge.whatsapp` | bridge | non | oui | `router.py`, `schemas.py`, `tests/` |
| `bridge.openrouter` | bridge | oui | oui | — |
| `bridge.mammouth` | bridge | oui | oui | — |
| `bridge.openai` | bridge | oui | oui | `i18n/`, `tests/` |
| `bridge.anthropic` | bridge | oui | oui | — |
| `bridge.deepseek` | bridge | oui | oui | — |
| `bridge.fireworks` | bridge | oui | oui | — |
| `bridge.groq` | bridge | oui | oui | — |
| `bridge.mistral` | bridge | oui | oui | — |
| `bridge.models_dev` | bridge | oui | oui | — |
| `bridge.together` | bridge | oui | oui | — |
| `bridge.cerebras` | bridge | oui | oui | — |
| `bridge.google` | bridge | oui | oui | — |
| `bridge.xai` | bridge | oui | oui | — |
| `bridge.nvidia` | bridge | oui | oui | — |
| `bridge.huggingface` | bridge | oui | oui | `tests/` |
| `bridge.cohere` | bridge | oui | oui | — |
| `bridge.perplexity` | bridge | oui | oui | — |
| `bridge.elevenlabs` | bridge | oui | oui | — |
| `bridge.sunoapi` | bridge | oui | oui | — |
| `bridge.byteplus` | bridge | oui | oui | — |
| `bridge.azure_speech` | bridge | oui | oui | — |
| `bridge.ollama` | bridge | oui | oui | — |

## Modules frontend

| Module | Existe | Capacités | Pages |
|---|---:|---|---:|
| `core/user` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `services`, `stores` | 5 |
| `core/team` | oui | `components`, `i18n.ts`, `pages`, `services`, `stores` | 1 |
| `core/authorize` | oui | `components`, `i18n.ts`, `pages`, `presentation.ts`, `services`, `stores` | 2 |
| `core/params` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `presentation.ts`, `services`, `stores` | 3 |
| `app/index` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `presentation.ts`, `services`, `stores` | 11 |
| `app/agent` | oui | `components`, `i18n.ts`, `navigation.ts`, `services`, `stores` | 0 |
| `app/harnesses` | oui | `components`, `i18n.ts`, `pages`, `services`, `stores` | 1 |
| `app/services` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `presentation.ts`, `services`, `stores` | 1 |
| `app/plugin` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `presentation.ts`, `services`, `stores` | 1 |
| `app/browser` | oui | `i18n.ts`, `navigation.ts`, `pages`, `services`, `stores` | 1 |
| `app/connection` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `services`, `stores` | 5 |
| `app/calendar` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `presentation.ts`, `services`, `stores` | 1 |
| `app/skill` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `services`, `stores` | 1 |
| `app/llm` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `presentation.ts`, `services`, `stores` | 3 |
| `app/task` | oui | `components`, `i18n.ts`, `navigation.ts`, `services`, `stores` | 0 |
| `app/conversation` | oui | `components`, `i18n.ts`, `services` | 0 |
| `app/chat` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `services`, `stores` | 1 |
| `app/voice` | oui | `components`, `i18n.ts`, `services` | 0 |
| `app/dream` | oui | `i18n.ts`, `navigation.ts`, `pages`, `services` | 1 |
| `app/topic` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `services` | 2 |
| `app/goal` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `presentation.ts`, `services`, `stores` | 1 |
| `app/share` | oui | `components` | 0 |
| `app/document` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `services`, `stores` | 3 |
| `app/memory` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `services`, `stores` | 2 |
| `app/file_share` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `presentation.ts`, `services`, `stores` | 2 |
| `app/dataset` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `services` | 1 |
| `app/lab` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `presentation.ts`, `services`, `stores` | 4 |
| `app/incident` | oui | `i18n.ts`, `navigation.ts`, `pages`, `services` | 1 |
| `app/process` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `services`, `stores` | 6 |
| `app/console` | oui | `i18n.ts`, `navigation.ts`, `pages`, `services`, `stores` | 1 |
| `bridge/nextcloud` | oui | `i18n.ts` | 0 |
| `bridge/matrix` | oui | `i18n.ts` | 0 |
| `bridge/telegram` | oui | `i18n.ts` | 0 |
| `bridge/whatsapp` | oui | `i18n.ts` | 0 |
| `bridge/one_bot` | oui | `i18n.ts` | 0 |
| `bridge/n8n` | oui | `components`, `i18n.ts`, `services` | 0 |
| `bridge/claude_agent` | oui | — | 0 |
| `bridge/codex` | oui | — | 0 |
| `bridge/deepseek_harness` | oui | — | 0 |
| `bridge/hermes` | oui | `components`, `i18n.ts`, `services`, `stores` | 0 |
| `bridge/ollama` | oui | `i18n.ts` | 0 |

## Dépendances backend inter-modules

| Source | Cible | Fichiers |
|---|---|---|
| `app.agent` | `app.file_share` | `back/app/agent/mcp.py`, `back/app/agent/resource_facade.py` |
| `app.agent` | `app.image` | `back/app/agent/avatar_generation.py`, `back/app/agent/input_analysis.py` |
| `app.agent` | `app.llm` | `back/app/agent/admin_service.py`, `back/app/agent/agent_service.py`, `back/app/agent/avatar_generation.py`, `back/app/agent/conversation_dispatch.py`, `back/app/agent/dispatcher.py`, `back/app/agent/facade.py`, `back/app/agent/janus.py`, `back/app/agent/model_resolver.py`, `back/app/agent/models.py`, `back/app/agent/openai_router.py`, `back/app/agent/planner_contracts.py`, `back/app/agent/planner_service.py`, `back/app/agent/realtime.py`, `back/app/agent/router.py`, `back/app/agent/tools.py` |
| `app.agent` | `app.messenger` | `back/app/agent/planner_service.py` |
| `app.agent` | `app.process` | `back/app/agent/janus.py`, `back/app/agent/openai_router.py`, `back/app/agent/realtime.py` |
| `app.agent` | `app.services` | `back/app/agent/admin_authorization.py`, `back/app/agent/agent_service.py`, `back/app/agent/defaults.py`, `back/app/agent/executor_service.py`, `back/app/agent/facade.py`, `back/app/agent/mcp.py`, `back/app/agent/planner_service.py`, `back/app/agent/realtime.py`, `back/app/agent/task_read_receipts.py` |
| `app.agent` | `app.share` | `back/app/agent/share_directory.py` |
| `app.agent` | `app.skill` | `back/app/agent/__init__.py`, `back/app/agent/agent_service.py`, `back/app/agent/defaults.py`, `back/app/agent/facade.py`, `back/app/agent/models.py` |
| `app.agent` | `core.authorize` | `back/app/agent/admin_authorization.py`, `back/app/agent/agent_service.py`, `back/app/agent/assertions.py`, `back/app/agent/avatar_generation.py`, `back/app/agent/defaults.py`, `back/app/agent/dialogue_service.py`, `back/app/agent/management_scope.py`, `back/app/agent/openai_router.py`, `back/app/agent/openai_service.py`, `back/app/agent/router.py`, `back/app/agent/team_router.py` |
| `app.agent` | `core.database` | `back/app/agent/admin_authorization.py`, `back/app/agent/admin_service.py`, `back/app/agent/agent_group_service.py`, `back/app/agent/agent_service.py`, `back/app/agent/authorization.py`, `back/app/agent/avatar_generation.py`, `back/app/agent/avatars.py`, `back/app/agent/defaults.py`, `back/app/agent/dialogue_service.py`, `back/app/agent/facade.py`, `back/app/agent/html_migration.py`, `back/app/agent/janus.py`, `back/app/agent/management_scope.py`, `back/app/agent/mcp.py`, `back/app/agent/models.py`, `back/app/agent/openai_service.py`, `back/app/agent/planner_service.py`, `back/app/agent/resource_facade.py`, `back/app/agent/router.py`, `back/app/agent/selection.py`, `back/app/agent/share_directory.py`, `back/app/agent/task_read_receipts.py`, `back/app/agent/team_directory.py`, `back/app/agent/team_router.py`, `back/app/agent/title_service.py` |
| `app.agent` | `core.dbadmin` | `back/app/agent/dbadmin.py`, `back/app/agent/defaults.py`, `back/app/agent/html_migration.py` |
| `app.agent` | `core.failure_journal` | `back/app/agent/facade.py` |
| `app.agent` | `core.i18n` | `back/app/agent/agent_service.py`, `back/app/agent/contracts.py`, `back/app/agent/dialogue_service.py`, `back/app/agent/dispatcher.py`, `back/app/agent/dispatcher_service.py`, `back/app/agent/executor_service.py`, `back/app/agent/janus.py`, `back/app/agent/model_resolver.py`, `back/app/agent/openai_router.py`, `back/app/agent/openai_schemas.py`, `back/app/agent/openai_service.py`, `back/app/agent/planner_service.py`, `back/app/agent/router.py`, `back/app/agent/tools.py` |
| `app.agent` | `core.native_runtime` | `back/app/agent/dispatcher_service.py`, `back/app/agent/facade.py`, `back/app/agent/html_migration.py`, `back/app/agent/planner_state.py` |
| `app.agent` | `core.params` | `back/app/agent/defaults.py`, `back/app/agent/dialogue_service.py`, `back/app/agent/dispatcher.py`, `back/app/agent/executor_service.py`, `back/app/agent/facade.py`, `back/app/agent/instructions.py`, `back/app/agent/janus.py`, `back/app/agent/planner_collection.py`, `back/app/agent/planner_contracts.py`, `back/app/agent/planner_service.py`, `back/app/agent/realtime.py`, `back/app/agent/registry.py` |
| `app.agent` | `core.settings` | `back/app/agent/html_migration.py` |
| `app.agent` | `core.team` | `back/app/agent/admin_authorization.py`, `back/app/agent/admin_service.py`, `back/app/agent/agent_group_service.py`, `back/app/agent/agent_service.py`, `back/app/agent/dialogue_service.py`, `back/app/agent/management_scope.py`, `back/app/agent/mcp.py`, `back/app/agent/models.py`, `back/app/agent/selection.py`, `back/app/agent/share_directory.py`, `back/app/agent/task_read_receipts.py`, `back/app/agent/team_directory.py`, `back/app/agent/team_router.py` |
| `app.agent` | `core.user` | `back/app/agent/admin_authorization.py`, `back/app/agent/admin_service.py`, `back/app/agent/agent_service.py`, `back/app/agent/avatar_generation.py`, `back/app/agent/defaults.py`, `back/app/agent/dialogue_service.py`, `back/app/agent/janus.py`, `back/app/agent/management_scope.py`, `back/app/agent/models.py`, `back/app/agent/openai_service.py`, `back/app/agent/router.py`, `back/app/agent/share_directory.py`, `back/app/agent/task_read_receipts.py`, `back/app/agent/team_directory.py` |
| `app.agent` | `core.util` | `back/app/agent/avatar_generation.py`, `back/app/agent/contact_discovery.py`, `back/app/agent/context.py`, `back/app/agent/contracts.py`, `back/app/agent/dispatcher.py`, `back/app/agent/html_migration.py`, `back/app/agent/models.py`, `back/app/agent/openai_service.py`, `back/app/agent/planner_service.py`, `back/app/agent/router.py`, `back/app/agent/schemas.py` |
| `app.audio` | `app.file_share` | `back/app/audio/file_transcript.py`, `back/app/audio/mcp.py` |
| `app.audio` | `app.llm` | `back/app/audio/mcp.py`, `back/app/audio/summary_service.py` |
| `app.audio` | `app.messenger` | `back/app/audio/mcp.py` |
| `app.audio` | `app.services` | `back/app/audio/mcp.py` |
| `app.audio` | `app.task` | `back/app/audio/summary_service.py` |
| `app.audio` | `bridge.youtube` | `back/app/audio/mcp.py` |
| `app.audio` | `core.i18n` | `back/app/audio/mcp.py` |
| `app.audio` | `core.params` | `back/app/audio/summary_service.py` |
| `app.browser` | `app.connection` | `back/app/browser/network.py`, `back/app/browser/router.py`, `back/app/browser/service.py` |
| `app.browser` | `app.file_share` | `back/app/browser/__init__.py`, `back/app/browser/mcp.py` |
| `app.browser` | `app.messenger` | `back/app/browser/network.py` |
| `app.browser` | `app.services` | `back/app/browser/mcp.py`, `back/app/browser/network.py`, `back/app/browser/service.py` |
| `app.browser` | `core.authorize` | `back/app/browser/router.py` |
| `app.browser` | `core.i18n` | `back/app/browser/mcp.py`, `back/app/browser/network.py` |
| `app.browser` | `core.params` | `back/app/browser/mcp.py`, `back/app/browser/service.py` |
| `app.browser` | `core.preview` | `back/app/browser/__init__.py`, `back/app/browser/service.py` |
| `app.browser` | `core.secrets` | `back/app/browser/router.py`, `back/app/browser/service.py` |
| `app.browser` | `core.settings` | `back/app/browser/service.py` |
| `app.browser` | `core.user` | `back/app/browser/__init__.py`, `back/app/browser/service.py` |
| `app.calendar` | `app.agent` | `back/app/calendar/__init__.py`, `back/app/calendar/context.py`, `back/app/calendar/dispatch.py`, `back/app/calendar/router.py`, `back/app/calendar/service.py`, `back/app/calendar/store.py` |
| `app.calendar` | `app.connection` | `back/app/calendar/__init__.py`, `back/app/calendar/awareness.py`, `back/app/calendar/connection_diagnostics.py`, `back/app/calendar/dispatch.py`, `back/app/calendar/resources.py`, `back/app/calendar/router.py`, `back/app/calendar/service.py`, `back/app/calendar/store.py`, `back/app/calendar/sync_progress.py`, `back/app/calendar/synchronization.py` |
| `app.calendar` | `app.contact` | `back/app/calendar/__init__.py`, `back/app/calendar/service.py` |
| `app.calendar` | `app.file_share` | `back/app/calendar/__init__.py` |
| `app.calendar` | `app.memory` | `back/app/calendar/awareness.py`, `back/app/calendar/context.py`, `back/app/calendar/mcp.py` |
| `app.calendar` | `app.process` | `back/app/calendar/dispatch.py`, `back/app/calendar/mcp.py`, `back/app/calendar/router.py`, `back/app/calendar/service.py` |
| `app.calendar` | `app.services` | `back/app/calendar/__init__.py`, `back/app/calendar/connection_diagnostics.py`, `back/app/calendar/mcp.py`, `back/app/calendar/resources.py`, `back/app/calendar/service.py`, `back/app/calendar/synchronization.py` |
| `app.calendar` | `core.authorize` | `back/app/calendar/router.py` |
| `app.calendar` | `core.database` | `back/app/calendar/connection_diagnostics.py`, `back/app/calendar/contact_links.py`, `back/app/calendar/dispatch.py`, `back/app/calendar/maintenance.py`, `back/app/calendar/models.py`, `back/app/calendar/resources.py`, `back/app/calendar/router.py`, `back/app/calendar/service.py`, `back/app/calendar/store.py`, `back/app/calendar/sync_progress.py`, `back/app/calendar/synchronization.py` |
| `app.calendar` | `core.dbadmin` | `back/app/calendar/dbadmin.py` |
| `app.calendar` | `core.params` | `back/app/calendar/context.py`, `back/app/calendar/service.py` |
| `app.calendar` | `core.user` | `back/app/calendar/router.py` |
| `app.calendar` | `core.util` | `back/app/calendar/crypto.py` |
| `app.chat` | `app.agent` | `back/app/chat/assertions.py`, `back/app/chat/document_conversation.py`, `back/app/chat/events.py`, `back/app/chat/router.py`, `back/app/chat/schemas.py` |
| `app.chat` | `app.browser` | `back/app/chat/router.py`, `back/app/chat/thumbnail_service.py` |
| `app.chat` | `app.code` | `back/app/chat/events.py`, `back/app/chat/router.py` |
| `app.chat` | `app.conversation` | `back/app/chat/desktop_screen.py`, `back/app/chat/document_previews.py`, `back/app/chat/events.py`, `back/app/chat/mcp.py`, `back/app/chat/mcp_apps.py`, `back/app/chat/router.py`, `back/app/chat/schemas.py` |
| `app.chat` | `app.document` | `back/app/chat/document_conversation.py` |
| `app.chat` | `app.file_share` | `back/app/chat/mcp.py` |
| `app.chat` | `app.messenger` | `back/app/chat/assertions.py`, `back/app/chat/desktop_screen.py`, `back/app/chat/document_conversation.py`, `back/app/chat/document_previews.py`, `back/app/chat/draft_service.py`, `back/app/chat/events.py`, `back/app/chat/mcp_apps.py`, `back/app/chat/provider.py`, `back/app/chat/push_service.py`, `back/app/chat/router.py`, `back/app/chat/schemas.py`, `back/app/chat/storage.py`, `back/app/chat/thumbnail_service.py` |
| `app.chat` | `app.services` | `back/app/chat/mcp.py`, `back/app/chat/router.py`, `back/app/chat/schemas.py` |
| `app.chat` | `app.topic` | `back/app/chat/router.py` |
| `app.chat` | `app.voice` | `back/app/chat/events.py`, `back/app/chat/router.py`, `back/app/chat/webrtc.py` |
| `app.chat` | `core.authorize` | `back/app/chat/_dbadmin_legacy.py`, `back/app/chat/assertions.py`, `back/app/chat/events.py`, `back/app/chat/privileges.py`, `back/app/chat/router.py`, `back/app/chat/webrtc.py` |
| `app.chat` | `core.database` | `back/app/chat/desktop_screen.py`, `back/app/chat/document_conversation.py`, `back/app/chat/draft_service.py`, `back/app/chat/emoji_service.py`, `back/app/chat/events.py`, `back/app/chat/mcp_apps.py`, `back/app/chat/models.py`, `back/app/chat/push_service.py`, `back/app/chat/router.py`, `back/app/chat/storage.py`, `back/app/chat/thumbnail_service.py`, `back/app/chat/webrtc.py` |
| `app.chat` | `core.dbadmin` | `back/app/chat/_dbadmin_legacy.py`, `back/app/chat/dbadmin.py` |
| `app.chat` | `core.i18n` | `back/app/chat/router.py` |
| `app.chat` | `core.params` | `back/app/chat/push_service.py`, `back/app/chat/router.py`, `back/app/chat/storage.py`, `back/app/chat/thumbnail_service.py` |
| `app.chat` | `core.scheduling` | `back/app/chat/__init__.py` |
| `app.chat` | `core.settings` | `back/app/chat/storage.py`, `back/app/chat/webrtc.py` |
| `app.chat` | `core.storage` | `back/app/chat/draft_service.py`, `back/app/chat/router.py`, `back/app/chat/storage.py` |
| `app.chat` | `core.user` | `back/app/chat/desktop_screen.py`, `back/app/chat/document_conversation.py`, `back/app/chat/draft_service.py`, `back/app/chat/events.py`, `back/app/chat/router.py`, `back/app/chat/webrtc.py` |
| `app.chat` | `core.util` | `back/app/chat/desktop_screen.py`, `back/app/chat/push_service.py`, `back/app/chat/router.py`, `back/app/chat/storage.py`, `back/app/chat/thumbnail_service.py` |
| `app.code` | `core.authorize` | `back/app/code/gateway.py`, `back/app/code/lifecycle.py`, `back/app/code/router.py`, `back/app/code/service.py` |
| `app.code` | `core.database` | `back/app/code/gateway.py`, `back/app/code/lifecycle.py`, `back/app/code/models.py`, `back/app/code/resource_facade.py`, `back/app/code/router.py`, `back/app/code/runtime_configuration.py`, `back/app/code/service.py` |
| `app.code` | `core.settings` | `back/app/code/gateway.py`, `back/app/code/service.py` |
| `app.code` | `core.user` | `back/app/code/lifecycle.py`, `back/app/code/router.py`, `back/app/code/service.py` |
| `app.connection` | `app.agent` | `back/app/connection/admin_service.py`, `back/app/connection/agent_admin_mcp.py`, `back/app/connection/connection_service.py`, `back/app/connection/function_permissions.py`, `back/app/connection/router.py` |
| `app.connection` | `app.services` | `back/app/connection/admin_service.py`, `back/app/connection/agent_admin_mcp.py`, `back/app/connection/agent_admin_service.py`, `back/app/connection/calendar_oauth.py`, `back/app/connection/connection_service.py`, `back/app/connection/function_permissions.py`, `back/app/connection/mcp.py`, `back/app/connection/oauth_runtime.py`, `back/app/connection/oauth_service.py`, `back/app/connection/router.py`, `back/app/connection/service_selection.py` |
| `app.connection` | `core.authorize` | `back/app/connection/assertions.py`, `back/app/connection/facade.py`, `back/app/connection/router.py` |
| `app.connection` | `core.database` | `back/app/connection/admin_service.py`, `back/app/connection/agent_admin_service.py`, `back/app/connection/connection_service.py`, `back/app/connection/function_permissions.py`, `back/app/connection/models.py`, `back/app/connection/oauth_runtime.py`, `back/app/connection/oauth_service.py`, `back/app/connection/router.py`, `back/app/connection/service_selection.py` |
| `app.connection` | `core.dbadmin` | `back/app/connection/dbadmin.py` |
| `app.connection` | `core.i18n` | `back/app/connection/connection_service.py`, `back/app/connection/oauth_runtime.py`, `back/app/connection/router.py` |
| `app.connection` | `core.settings` | `back/app/connection/oauth_service.py` |
| `app.connection` | `core.user` | `back/app/connection/router.py` |
| `app.connection` | `core.util` | `back/app/connection/connection_service.py`, `back/app/connection/oauth_service.py` |
| `app.console` | `app.agent` | `back/app/console/__init__.py`, `back/app/console/connection_service.py`, `back/app/console/editor_service.py`, `back/app/console/provisioning.py`, `back/app/console/router.py` |
| `app.console` | `app.connection` | `back/app/console/connection_service.py`, `back/app/console/editor_service.py`, `back/app/console/provisioning.py`, `back/app/console/router.py` |
| `app.console` | `app.file_share` | `back/app/console/file_transport.py` |
| `app.console` | `app.services` | `back/app/console/__init__.py`, `back/app/console/connection_service.py`, `back/app/console/editor_service.py`, `back/app/console/file_transport.py`, `back/app/console/mcp.py`, `back/app/console/provisioning.py`, `back/app/console/router.py`, `back/app/console/ssh_client.py` |
| `app.console` | `core.authorize` | `back/app/console/router.py` |
| `app.console` | `core.database` | `back/app/console/connection_service.py`, `back/app/console/editor_service.py` |
| `app.console` | `core.i18n` | `back/app/console/connection_service.py` |
| `app.console` | `core.util` | `back/app/console/file_transport.py` |
| `app.contact` | `app.agent` | `back/app/contact/discovery.py`, `back/app/contact/mcp.py`, `back/app/contact/router.py` |
| `app.contact` | `app.conversation` | `back/app/contact/service.py` |
| `app.contact` | `app.llm` | `back/app/contact/discovery.py`, `back/app/contact/discovery_inference.py` |
| `app.contact` | `app.memory` | `back/app/contact/countries.py`, `back/app/contact/directory.py`, `back/app/contact/discovery.py`, `back/app/contact/discovery_inference.py`, `back/app/contact/facade.py`, `back/app/contact/mcp.py`, `back/app/contact/reconciliation.py`, `back/app/contact/resources.py`, `back/app/contact/router.py`, `back/app/contact/schemas.py`, `back/app/contact/service.py` |
| `app.contact` | `app.messenger` | `back/app/contact/service.py` |
| `app.contact` | `app.services` | `back/app/contact/mcp.py` |
| `app.contact` | `app.task` | `back/app/contact/service.py` |
| `app.contact` | `core.authorize` | `back/app/contact/router.py` |
| `app.contact` | `core.database` | `back/app/contact/directory.py`, `back/app/contact/discovery.py`, `back/app/contact/discovery_inference.py`, `back/app/contact/models.py`, `back/app/contact/reconciliation.py`, `back/app/contact/service.py` |
| `app.contact` | `core.params` | `back/app/contact/countries.py`, `back/app/contact/discovery.py`, `back/app/contact/reconciliation.py` |
| `app.contact` | `core.util` | `back/app/contact/countries.py`, `back/app/contact/directory.py`, `back/app/contact/discovery.py`, `back/app/contact/discovery_inference.py` |
| `app.conversation` | `app.agent` | `back/app/conversation/artifact_delivery.py`, `back/app/conversation/checkpoint_journal.py`, `back/app/conversation/contact_authorization.py`, `back/app/conversation/context.py`, `back/app/conversation/contracts.py`, `back/app/conversation/deep.py`, `back/app/conversation/deep_failures.py`, `back/app/conversation/directives.py`, `back/app/conversation/facade.py`, `back/app/conversation/inspection_service.py`, `back/app/conversation/mcp.py`, `back/app/conversation/monitoring_service.py`, `back/app/conversation/native_scheduler.py`, `back/app/conversation/native_turn_admission.py`, `back/app/conversation/process_admission.py`, `back/app/conversation/process_inputs.py`, `back/app/conversation/router.py`, `back/app/conversation/runtime.py`, `back/app/conversation/scheduler.py`, `back/app/conversation/service.py`, `back/app/conversation/task_objective.py` |
| `app.conversation` | `app.code` | `back/app/conversation/repository_display.py`, `back/app/conversation/service.py` |
| `app.conversation` | `app.connection` | `back/app/conversation/contact_authorization.py`, `back/app/conversation/context.py`, `back/app/conversation/facade.py`, `back/app/conversation/inspection_service.py`, `back/app/conversation/monitoring_service.py`, `back/app/conversation/process_admission.py`, `back/app/conversation/process_inputs.py`, `back/app/conversation/process_interactions.py`, `back/app/conversation/resource_facade.py`, `back/app/conversation/scheduler.py`, `back/app/conversation/service.py`, `back/app/conversation/task_projection.py` |
| `app.conversation` | `app.file_share` | `back/app/conversation/artifact_delivery.py`, `back/app/conversation/context.py`, `back/app/conversation/mcp.py`, `back/app/conversation/process_interactions.py`, `back/app/conversation/process_outputs.py`, `back/app/conversation/service.py` |
| `app.conversation` | `app.llm` | `back/app/conversation/facade.py`, `back/app/conversation/inspection_service.py`, `back/app/conversation/management_service.py`, `back/app/conversation/mcp.py`, `back/app/conversation/monitoring_service.py`, `back/app/conversation/process_admission.py`, `back/app/conversation/process_inputs.py`, `back/app/conversation/schemas.py`, `back/app/conversation/service.py`, `back/app/conversation/task_objective.py` |
| `app.conversation` | `app.messenger` | `back/app/conversation/contact_authorization.py`, `back/app/conversation/context.py`, `back/app/conversation/deep.py`, `back/app/conversation/document_display.py`, `back/app/conversation/facade.py`, `back/app/conversation/inspection_service.py`, `back/app/conversation/mcp.py`, `back/app/conversation/monitoring_service.py`, `back/app/conversation/native_scheduler.py`, `back/app/conversation/process_admission.py`, `back/app/conversation/process_editor_context.py`, `back/app/conversation/process_inputs.py`, `back/app/conversation/process_interactions.py`, `back/app/conversation/process_outputs.py`, `back/app/conversation/repository_display.py`, `back/app/conversation/resource_facade.py`, `back/app/conversation/scheduler.py`, `back/app/conversation/service.py`, `back/app/conversation/task_projection.py`, `back/app/conversation/work_projection.py` |
| `app.conversation` | `app.process` | `back/app/conversation/contracts.py`, `back/app/conversation/facade.py`, `back/app/conversation/mcp.py`, `back/app/conversation/process_admission.py`, `back/app/conversation/process_inputs.py`, `back/app/conversation/process_interactions.py`, `back/app/conversation/progress.py`, `back/app/conversation/scheduler.py`, `back/app/conversation/service.py`, `back/app/conversation/work_projection.py` |
| `app.conversation` | `app.services` | `back/app/conversation/checkpoint_journal.py`, `back/app/conversation/contracts.py`, `back/app/conversation/deep.py`, `back/app/conversation/facade.py`, `back/app/conversation/mcp.py`, `back/app/conversation/process_admission.py`, `back/app/conversation/process_inputs.py`, `back/app/conversation/process_interactions.py`, `back/app/conversation/repository_display.py`, `back/app/conversation/resource_facade.py`, `back/app/conversation/service.py` |
| `app.conversation` | `app.task` | `back/app/conversation/contracts.py`, `back/app/conversation/facade.py`, `back/app/conversation/inspection_service.py`, `back/app/conversation/mcp.py`, `back/app/conversation/monitoring_service.py`, `back/app/conversation/progress.py`, `back/app/conversation/repository_display.py`, `back/app/conversation/scheduler.py`, `back/app/conversation/schemas.py`, `back/app/conversation/service.py`, `back/app/conversation/task_projection.py`, `back/app/conversation/work_projection.py` |
| `app.conversation` | `core.authorize` | `back/app/conversation/router.py`, `back/app/conversation/service.py` |
| `app.conversation` | `core.database` | `back/app/conversation/activity_facade.py`, `back/app/conversation/checkpoint_journal.py`, `back/app/conversation/contact_authorization.py`, `back/app/conversation/context.py`, `back/app/conversation/deep.py`, `back/app/conversation/deep_failures.py`, `back/app/conversation/facade.py`, `back/app/conversation/inspection_service.py`, `back/app/conversation/management_service.py`, `back/app/conversation/mcp.py`, `back/app/conversation/models.py`, `back/app/conversation/monitoring_service.py`, `back/app/conversation/native_scheduler.py`, `back/app/conversation/native_turn_admission.py`, `back/app/conversation/preparation.py`, `back/app/conversation/process_admission.py`, `back/app/conversation/process_inputs.py`, `back/app/conversation/process_interactions.py`, `back/app/conversation/process_outputs.py`, `back/app/conversation/progress.py`, `back/app/conversation/repository_display.py`, `back/app/conversation/resource_facade.py`, `back/app/conversation/scheduler.py`, `back/app/conversation/service.py`, `back/app/conversation/task_projection.py`, `back/app/conversation/work_projection.py` |
| `app.conversation` | `core.failure_journal` | `back/app/conversation/deep_failures.py`, `back/app/conversation/scheduler.py` |
| `app.conversation` | `core.i18n` | `back/app/conversation/contact_authorization.py`, `back/app/conversation/deep.py`, `back/app/conversation/process_inputs.py`, `back/app/conversation/process_interactions.py`, `back/app/conversation/process_outputs.py`, `back/app/conversation/router.py`, `back/app/conversation/service.py`, `back/app/conversation/task_objective.py` |
| `app.conversation` | `core.native_runtime` | `back/app/conversation/checkpoint_journal.py`, `back/app/conversation/native_scheduler.py`, `back/app/conversation/native_turn_admission.py` |
| `app.conversation` | `core.params` | `back/app/conversation/deep.py`, `back/app/conversation/service.py`, `back/app/conversation/task_objective.py` |
| `app.conversation` | `core.settings` | `back/app/conversation/mcp.py` |
| `app.conversation` | `core.user` | `back/app/conversation/process_inputs.py`, `back/app/conversation/process_interactions.py` |
| `app.conversation` | `core.util` | `back/app/conversation/checkpoint_journal.py`, `back/app/conversation/deep.py`, `back/app/conversation/native_scheduler.py`, `back/app/conversation/task_objective.py` |
| `app.dashboard` | `app.agent` | `back/app/dashboard/dashboard_service.py`, `back/app/dashboard/router.py` |
| `app.dashboard` | `app.llm` | `back/app/dashboard/dashboard_service.py` |
| `app.dashboard` | `app.task` | `back/app/dashboard/dashboard_service.py` |
| `app.dashboard` | `core.authorize` | `back/app/dashboard/router.py` |
| `app.dashboard` | `core.database` | `back/app/dashboard/dashboard_service.py` |
| `app.dashboard` | `core.util` | `back/app/dashboard/dashboard_service.py` |
| `app.dataset` | `app.document` | `back/app/dataset/__init__.py`, `back/app/dataset/access.py`, `back/app/dataset/apps.py`, `back/app/dataset/attachments.py`, `back/app/dataset/bootstrap.py`, `back/app/dataset/compatibility.py`, `back/app/dataset/contracts.py`, `back/app/dataset/dbadmin.py`, `back/app/dataset/facade.py`, `back/app/dataset/library.py`, `back/app/dataset/mcp.py`, `back/app/dataset/migration.py`, `back/app/dataset/models.py`, `back/app/dataset/organization.py`, `back/app/dataset/ownership.py`, `back/app/dataset/passages.py`, `back/app/dataset/privileges.py`, `back/app/dataset/projection.py`, `back/app/dataset/provider.py`, `back/app/dataset/query.py`, `back/app/dataset/resource_summaries.py`, `back/app/dataset/router.py`, `back/app/dataset/search.py`, `back/app/dataset/search_index.py`, `back/app/dataset/search_predicates.py`, `back/app/dataset/service.py`, `back/app/dataset/sharing.py`, `back/app/dataset/topic_assignment.py`, `back/app/dataset/usage.py`, `back/app/dataset/values.py` |
| `app.document` | `app.agent` | `back/app/document/access.py`, `back/app/document/agent_library.py`, `back/app/document/assertions.py`, `back/app/document/bootstrap.py`, `back/app/document/bulk_moves.py`, `back/app/document/data/access.py`, `back/app/document/data/apps.py`, `back/app/document/data/attachments.py`, `back/app/document/data/compatibility.py`, `back/app/document/data/contracts.py`, `back/app/document/data/ownership.py`, `back/app/document/data/router.py`, `back/app/document/data/service.py`, `back/app/document/data/topic_assignment.py`, `back/app/document/data/usage.py`, `back/app/document/dataset_attachments.py`, `back/app/document/dataset_port.py`, `back/app/document/dataset_references.py`, `back/app/document/dataset_usage.py`, `back/app/document/document_app_service.py`, `back/app/document/document_icons.py`, `back/app/document/document_nesting.py`, `back/app/document/document_order.py`, `back/app/document/document_policy.py`, `back/app/document/document_service.py`, `back/app/document/document_sharing.py`, `back/app/document/document_tags.py`, `back/app/document/events.py`, `back/app/document/file_import.py`, `back/app/document/folder_resources.py`, `back/app/document/folder_sharing.py`, `back/app/document/internal_attachments.py`, `back/app/document/item_sharing.py`, `back/app/document/keyword_actions.py`, `back/app/document/library_queries.py`, `back/app/document/mcp.py`, `back/app/document/process_references.py`, `back/app/document/resource_service.py`, `back/app/document/router.py`, `back/app/document/sharing_inheritance.py`, `back/app/document/task_read_receipts.py`, `back/app/document/topic_assignment.py`, `back/app/document/topic_library.py`, `back/app/document/workflow_documents.py` |
| `app.document` | `app.conversation` | `back/app/document/bootstrap.py`, `back/app/document/conversation_document_adapter.py`, `back/app/document/resource_service.py` |
| `app.document` | `app.file_share` | `back/app/document/data/apps.py`, `back/app/document/data/attachments.py`, `back/app/document/data/bootstrap.py`, `back/app/document/data/provider.py`, `back/app/document/data/search.py`, `back/app/document/data/values.py` |
| `app.document` | `app.goal` | `back/app/document/bootstrap.py`, `back/app/document/goal_document_adapter.py` |
| `app.document` | `app.llm` | `back/app/document/data/search.py`, `back/app/document/data/search_index.py`, `back/app/document/summary_service.py` |
| `app.document` | `app.memory` | `back/app/document/data/provider.py`, `back/app/document/data/router.py`, `back/app/document/data/service.py` |
| `app.document` | `app.process` | `back/app/document/internal_attachments.py`, `back/app/document/process_references.py` |
| `app.document` | `app.services` | `back/app/document/data/mcp.py`, `back/app/document/item_sharing.py`, `back/app/document/mcp.py`, `back/app/document/task_read_receipts.py`, `back/app/document/tool_access.py` |
| `app.document` | `app.share` | `back/app/document/access.py`, `back/app/document/data/access.py`, `back/app/document/data/compatibility.py`, `back/app/document/data/dbadmin.py`, `back/app/document/data/library.py`, `back/app/document/data/models.py`, `back/app/document/data/ownership.py`, `back/app/document/data/router.py`, `back/app/document/data/service.py`, `back/app/document/data/sharing.py`, `back/app/document/dataset_migration.py`, `back/app/document/dataset_port.py`, `back/app/document/folder_resources.py`, `back/app/document/folder_sharing.py`, `back/app/document/goal_document_adapter.py`, `back/app/document/item_sharing.py`, `back/app/document/library_queries.py`, `back/app/document/models.py`, `back/app/document/process_migration.py`, `back/app/document/resource_service.py`, `back/app/document/schemas.py`, `back/app/document/sharing_inheritance.py` |
| `app.document` | `app.task` | `back/app/document/data/provider.py`, `back/app/document/data/service.py`, `back/app/document/document_service.py`, `back/app/document/file_facade.py`, `back/app/document/mcp.py`, `back/app/document/resource_service.py` |
| `app.document` | `core.authorize` | `back/app/document/access.py`, `back/app/document/assertions.py`, `back/app/document/bulk_moves.py`, `back/app/document/data/access.py`, `back/app/document/data/bootstrap.py`, `back/app/document/data/privileges.py`, `back/app/document/data/router.py`, `back/app/document/dataset_usage.py`, `back/app/document/document_policy.py`, `back/app/document/item_sharing.py`, `back/app/document/router.py` |
| `app.document` | `core.database` | `back/app/document/access.py`, `back/app/document/agent_library.py`, `back/app/document/automation.py`, `back/app/document/bulk_moves.py`, `back/app/document/content.py`, `back/app/document/conversation_document_adapter.py`, `back/app/document/creation_keys.py`, `back/app/document/data/access.py`, `back/app/document/data/apps.py`, `back/app/document/data/attachments.py`, `back/app/document/data/bootstrap.py`, `back/app/document/data/compatibility.py`, `back/app/document/data/library.py`, `back/app/document/data/mcp.py`, `back/app/document/data/migration.py`, `back/app/document/data/models.py`, `back/app/document/data/organization.py`, `back/app/document/data/ownership.py`, `back/app/document/data/projection.py`, `back/app/document/data/provider.py`, `back/app/document/data/resource_summaries.py`, `back/app/document/data/router.py`, `back/app/document/data/search.py`, `back/app/document/data/search_index.py`, `back/app/document/data/service.py`, `back/app/document/data/sharing.py`, `back/app/document/data/topic_assignment.py`, `back/app/document/data/usage.py`, `back/app/document/dataset_attachments.py`, `back/app/document/dataset_migration.py`, `back/app/document/dataset_port.py`, `back/app/document/dataset_references.py`, `back/app/document/dataset_usage.py`, `back/app/document/dbadmin.py`, `back/app/document/document_app_security.py`, `back/app/document/document_app_service.py`, `back/app/document/document_attachment_service.py`, `back/app/document/document_icons.py`, `back/app/document/document_library_filters.py`, `back/app/document/document_nesting.py`, `back/app/document/document_order.py`, `back/app/document/document_service.py`, `back/app/document/document_structure.py`, `back/app/document/document_tags.py`, `back/app/document/document_thumbnail_service.py`, `back/app/document/effective_sharing.py`, `back/app/document/events.py`, `back/app/document/file_facade.py`, `back/app/document/folder_resources.py`, `back/app/document/folder_sharing.py`, `back/app/document/folder_tree.py`, `back/app/document/goal_document_adapter.py`, `back/app/document/inline_content.py`, `back/app/document/interface.py`, `back/app/document/item_sharing.py`, `back/app/document/keyword_actions.py`, `back/app/document/library_queries.py`, `back/app/document/lifecycle.py`, `back/app/document/models.py`, `back/app/document/process_migration.py`, `back/app/document/query_policy.py`, `back/app/document/resource_service.py`, `back/app/document/resource_summaries.py`, `back/app/document/revision_batching.py`, `back/app/document/revision_queries.py`, `back/app/document/router.py`, `back/app/document/sharing_inheritance.py`, `back/app/document/task_read_receipts.py`, `back/app/document/tool_access.py`, `back/app/document/topic_assignment.py`, `back/app/document/topic_library.py`, `back/app/document/workflow_documents.py` |
| `app.document` | `core.dbadmin` | `back/app/document/data/dbadmin.py`, `back/app/document/dbadmin.py`, `back/app/document/independence.py`, `back/app/document/summary_retirement.py`, `back/app/document/tool_migration.py`, `back/app/document/unification.py` |
| `app.document` | `core.document` | `back/app/document/converted_import.py`, `back/app/document/document_thumbnail_service.py` |
| `app.document` | `core.i18n` | `back/app/document/resource_service.py` |
| `app.document` | `core.native_runtime` | `back/app/document/dbadmin.py`, `back/app/document/native_codecs.py`, `back/app/document/task_read_receipts.py`, `back/app/document/wasm_codec.py` |
| `app.document` | `core.params` | `back/app/document/archive_import.py`, `back/app/document/content_limits.py`, `back/app/document/data/attachments.py`, `back/app/document/data/resource_summaries.py`, `back/app/document/document_attachment_service.py`, `back/app/document/document_thumbnail_service.py`, `back/app/document/resource_summaries.py`, `back/app/document/router.py` |
| `app.document` | `core.preview` | `back/app/document/document_export.py`, `back/app/document/document_image_import.py`, `back/app/document/document_links.py`, `back/app/document/document_thumbnail_service.py`, `back/app/document/router.py` |
| `app.document` | `core.settings` | `back/app/document/document_thumbnail_cache.py` |
| `app.document` | `core.storage` | `back/app/document/automation.py`, `back/app/document/content.py`, `back/app/document/converted_import.py`, `back/app/document/data/attachments.py`, `back/app/document/data/compatibility.py`, `back/app/document/data/migration.py`, `back/app/document/data/provider.py`, `back/app/document/data/router.py`, `back/app/document/dataset_migration.py`, `back/app/document/document_attachment_service.py`, `back/app/document/document_cloning.py`, `back/app/document/goal_document_adapter.py`, `back/app/document/inline_content.py`, `back/app/document/process_migration.py`, `back/app/document/resource_service.py`, `back/app/document/resource_summaries.py`, `back/app/document/router.py`, `back/app/document/summary_service.py` |
| `app.document` | `core.team` | `back/app/document/access.py`, `back/app/document/bootstrap.py`, `back/app/document/data/service.py`, `back/app/document/effective_sharing.py`, `back/app/document/sharing_inheritance.py`, `back/app/document/task_read_receipts.py` |
| `app.document` | `core.user` | `back/app/document/access.py`, `back/app/document/bootstrap.py`, `back/app/document/bulk_moves.py`, `back/app/document/data/access.py`, `back/app/document/data/bootstrap.py`, `back/app/document/data/compatibility.py`, `back/app/document/data/contracts.py`, `back/app/document/data/service.py`, `back/app/document/dataset_attachments.py`, `back/app/document/dataset_port.py`, `back/app/document/dataset_references.py`, `back/app/document/dataset_usage.py`, `back/app/document/document_attachment_service.py`, `back/app/document/document_cloning.py`, `back/app/document/document_export.py`, `back/app/document/document_image_import.py`, `back/app/document/document_links.py`, `back/app/document/document_policy.py`, `back/app/document/document_service.py`, `back/app/document/document_sharing.py`, `back/app/document/document_thumbnail_service.py`, `back/app/document/events.py`, `back/app/document/file_import.py`, `back/app/document/folder_resources.py`, `back/app/document/folder_tree.py`, `back/app/document/format_facade.py`, `back/app/document/interface.py`, `back/app/document/internal_attachments.py`, `back/app/document/item_sharing.py`, `back/app/document/library_queries.py`, `back/app/document/process_references.py`, `back/app/document/resource_service.py`, `back/app/document/resource_summaries.py`, `back/app/document/router.py`, `back/app/document/sharing_inheritance.py`, `back/app/document/summary_service.py`, `back/app/document/task_read_receipts.py`, `back/app/document/workflow_documents.py` |
| `app.document` | `core.util` | `back/app/document/agent_html_layout.py`, `back/app/document/converted_import.py`, `back/app/document/data/attachments.py`, `back/app/document/data/provider.py`, `back/app/document/data/resource_summaries.py`, `back/app/document/data/service.py`, `back/app/document/document_attachment_service.py`, `back/app/document/document_links.py`, `back/app/document/document_service.py`, `back/app/document/document_thumbnail_service.py`, `back/app/document/file_facade.py`, `back/app/document/file_import.py`, `back/app/document/formats.py`, `back/app/document/inline_content.py`, `back/app/document/mindmap/__init__.py`, `back/app/document/models.py`, `back/app/document/resource_service.py`, `back/app/document/resource_summaries.py`, `back/app/document/router.py`, `back/app/document/schemas.py`, `back/app/document/text/__init__.py` |
| `app.documentation` | `core.database` | `back/app/documentation/__main__.py`, `back/app/documentation/models.py`, `back/app/documentation/search.py` |
| `app.dream` | `app.agent` | `back/app/dream/events.py`, `back/app/dream/manual.py`, `back/app/dream/monitoring_service.py`, `back/app/dream/router.py`, `back/app/dream/scheduler.py` |
| `app.dream` | `app.connection` | `back/app/dream/evidence_access.py`, `back/app/dream/mechanisms/conversation_memory.py`, `back/app/dream/mechanisms/sequential_topic_classification.py`, `back/app/dream/mechanisms/topic_classification.py`, `back/app/dream/monitoring_service.py` |
| `app.dream` | `app.contact` | `back/app/dream/mechanisms/contact_reconciliation.py` |
| `app.dream` | `app.conversation` | `back/app/dream/mechanisms/conversation_memory.py`, `back/app/dream/mechanisms/sequential_topic_classification.py`, `back/app/dream/mechanisms/topic_classification.py`, `back/app/dream/monitoring_service.py` |
| `app.dream` | `app.dataset` | `back/app/dream/mechanisms/dataset_index.py`, `back/app/dream/mechanisms/resource_summaries.py`, `back/app/dream/mechanisms/resource_topic_classification.py`, `back/app/dream/monitoring_service.py` |
| `app.dream` | `app.document` | `back/app/dream/manual.py`, `back/app/dream/mechanisms/document_structure.py`, `back/app/dream/mechanisms/file_thumbnails.py`, `back/app/dream/mechanisms/memory_extraction.py`, `back/app/dream/mechanisms/resource_summaries.py`, `back/app/dream/mechanisms/resource_topic_classification.py`, `back/app/dream/mechanisms/task_outcome_reflection.py`, `back/app/dream/monitoring_service.py`, `back/app/dream/outcome_evidence.py`, `back/app/dream/router.py` |
| `app.dream` | `app.goal` | `back/app/dream/outcome_evidence.py` |
| `app.dream` | `app.llm` | `back/app/dream/attachment_processing.py`, `back/app/dream/evaluation.py`, `back/app/dream/evidence_access.py`, `back/app/dream/live_topics.py`, `back/app/dream/manual.py`, `back/app/dream/mechanisms/attachment_memory.py`, `back/app/dream/mechanisms/contact_reconciliation.py`, `back/app/dream/mechanisms/conversation_memory.py`, `back/app/dream/mechanisms/dataset_index.py`, `back/app/dream/mechanisms/memory_decisions.py`, `back/app/dream/mechanisms/memory_extraction.py`, `back/app/dream/mechanisms/resource_summaries.py`, `back/app/dream/mechanisms/resource_topic_classification.py`, `back/app/dream/mechanisms/sequential_topic_classification.py`, `back/app/dream/mechanisms/task_memory.py`, `back/app/dream/mechanisms/task_outcome_reflection.py`, `back/app/dream/mechanisms/topic_classification.py`, `back/app/dream/monitoring_service.py`, `back/app/dream/scheduler.py`, `back/app/dream/schemas.py` |
| `app.dream` | `app.memory` | `back/app/dream/__init__.py`, `back/app/dream/contracts.py`, `back/app/dream/manual.py`, `back/app/dream/mechanisms/attachment_memory.py`, `back/app/dream/mechanisms/conversation_memory.py`, `back/app/dream/mechanisms/document_structure.py`, `back/app/dream/mechanisms/file_thumbnails.py`, `back/app/dream/mechanisms/memory_extraction.py`, `back/app/dream/mechanisms/memory_maintenance.py`, `back/app/dream/mechanisms/process_memory.py`, `back/app/dream/mechanisms/stale_memory.py`, `back/app/dream/mechanisms/task_memory.py`, `back/app/dream/mechanisms/task_outcome_reflection.py`, `back/app/dream/outcome_evidence.py`, `back/app/dream/router.py`, `back/app/dream/scheduler.py` |
| `app.dream` | `app.messenger` | `back/app/dream/evidence_access.py`, `back/app/dream/live_topics.py`, `back/app/dream/mechanisms/conversation_memory.py`, `back/app/dream/mechanisms/sequential_topic_classification.py`, `back/app/dream/mechanisms/topic_classification.py`, `back/app/dream/monitoring_service.py` |
| `app.dream` | `app.process` | `back/app/dream/mechanisms/process_memory.py` |
| `app.dream` | `app.task` | `back/app/dream/mechanisms/conversation_memory.py`, `back/app/dream/mechanisms/sequential_topic_classification.py`, `back/app/dream/mechanisms/task_memory.py`, `back/app/dream/mechanisms/task_outcome_reflection.py`, `back/app/dream/mechanisms/topic_classification.py`, `back/app/dream/monitoring_service.py`, `back/app/dream/outcome_evidence.py`, `back/app/dream/scheduler.py` |
| `app.dream` | `app.topic` | `back/app/dream/mechanisms/conversation_memory.py`, `back/app/dream/mechanisms/resource_topic_classification.py`, `back/app/dream/mechanisms/sequential_topic_classification.py`, `back/app/dream/mechanisms/task_memory.py`, `back/app/dream/mechanisms/task_outcome_reflection.py`, `back/app/dream/mechanisms/topic_classification.py` |
| `app.dream` | `app.voice` | `back/app/dream/monitoring_service.py`, `back/app/dream/scheduler.py` |
| `app.dream` | `core.authorize` | `back/app/dream/events.py`, `back/app/dream/router.py` |
| `app.dream` | `core.database` | `back/app/dream/attachment_processing.py`, `back/app/dream/events.py`, `back/app/dream/evidence_access.py`, `back/app/dream/live_topics.py`, `back/app/dream/manual.py`, `back/app/dream/mechanisms/attachment_memory.py`, `back/app/dream/mechanisms/contact_reconciliation.py`, `back/app/dream/mechanisms/conversation_memory.py`, `back/app/dream/mechanisms/dataset_index.py`, `back/app/dream/mechanisms/document_structure.py`, `back/app/dream/mechanisms/file_catalogue.py`, `back/app/dream/mechanisms/file_thumbnails.py`, `back/app/dream/mechanisms/memory_maintenance.py`, `back/app/dream/mechanisms/process_memory.py`, `back/app/dream/mechanisms/resource_index.py`, `back/app/dream/mechanisms/resource_summaries.py`, `back/app/dream/mechanisms/resource_topic_classification.py`, `back/app/dream/mechanisms/sequential_topic_classification.py`, `back/app/dream/mechanisms/stale_memory.py`, `back/app/dream/mechanisms/task_memory.py`, `back/app/dream/mechanisms/task_outcome_reflection.py`, `back/app/dream/mechanisms/topic_classification.py`, `back/app/dream/models.py`, `back/app/dream/monitoring_service.py`, `back/app/dream/scheduler.py`, `back/app/dream/service.py` |
| `app.dream` | `core.dbadmin` | `back/app/dream/dbadmin.py` |
| `app.dream` | `core.document` | `back/app/dream/attachment_processing.py`, `back/app/dream/manual.py`, `back/app/dream/mechanisms/file_thumbnails.py` |
| `app.dream` | `core.i18n` | `back/app/dream/attachment_processing.py`, `back/app/dream/language.py`, `back/app/dream/mechanisms/sequential_topic_classification.py`, `back/app/dream/mechanisms/task_outcome_reflection.py`, `back/app/dream/mechanisms/topic_classification.py` |
| `app.dream` | `core.params` | `back/app/dream/mechanisms/attachment_memory.py`, `back/app/dream/mechanisms/contact_reconciliation.py`, `back/app/dream/mechanisms/conversation_memory.py`, `back/app/dream/mechanisms/file_catalogue.py`, `back/app/dream/mechanisms/memory_extraction.py`, `back/app/dream/mechanisms/memory_maintenance.py`, `back/app/dream/mechanisms/resource_topic_classification.py`, `back/app/dream/mechanisms/stale_memory.py`, `back/app/dream/mechanisms/task_memory.py`, `back/app/dream/mechanisms/task_outcome_reflection.py`, `back/app/dream/mechanisms/topic_classification.py`, `back/app/dream/registry.py`, `back/app/dream/scheduler.py`, `back/app/dream/service.py` |
| `app.dream` | `core.preview` | `back/app/dream/manual.py`, `back/app/dream/mechanisms/file_thumbnails.py` |
| `app.dream` | `core.user` | `back/app/dream/events.py`, `back/app/dream/manual.py`, `back/app/dream/mechanisms/file_thumbnails.py` |
| `app.dream` | `core.util` | `back/app/dream/attachment_processing.py`, `back/app/dream/contracts.py`, `back/app/dream/mechanisms/resource_topic_classification.py` |
| `app.file_share` | `app.agent` | `back/app/file_share/__init__.py`, `back/app/file_share/browser.py`, `back/app/file_share/browser_policy.py`, `back/app/file_share/browser_router.py`, `back/app/file_share/document_import.py`, `back/app/file_share/galaris_provider.py`, `back/app/file_share/mcp.py`, `back/app/file_share/messenger_transport.py`, `back/app/file_share/planner_adapter.py`, `back/app/file_share/resource_contracts.py`, `back/app/file_share/router.py` |
| `app.file_share` | `app.connection` | `back/app/file_share/catalogue.py`, `back/app/file_share/catalogue_resources.py`, `back/app/file_share/connection_diagnostics.py`, `back/app/file_share/file_share_service.py`, `back/app/file_share/indexing.py`, `back/app/file_share/resource_observation.py`, `back/app/file_share/thumbnail_service.py` |
| `app.file_share` | `app.console` | `back/app/file_share/browser.py`, `back/app/file_share/catalogue.py`, `back/app/file_share/file_share_service.py`, `back/app/file_share/resource_service.py` |
| `app.file_share` | `app.conversation` | `back/app/file_share/galaris_provider.py` |
| `app.file_share` | `app.document` | `back/app/file_share/__init__.py`, `back/app/file_share/browser.py`, `back/app/file_share/browser_policy.py`, `back/app/file_share/browser_router.py`, `back/app/file_share/catalogue_resources.py`, `back/app/file_share/document_folders.py`, `back/app/file_share/document_import.py`, `back/app/file_share/facade.py`, `back/app/file_share/managed_files.py`, `back/app/file_share/mcp.py`, `back/app/file_share/resource_index.py`, `back/app/file_share/resource_index_query.py`, `back/app/file_share/resource_service.py` |
| `app.file_share` | `app.documentation` | `back/app/file_share/documentation_provider.py` |
| `app.file_share` | `app.goal` | `back/app/file_share/browser_policy.py`, `back/app/file_share/galaris_provider.py` |
| `app.file_share` | `app.image` | `back/app/file_share/file_share_service.py` |
| `app.file_share` | `app.memory` | `back/app/file_share/__init__.py`, `back/app/file_share/browser_router.py`, `back/app/file_share/catalogue.py`, `back/app/file_share/catalogue_resources.py`, `back/app/file_share/enrichment.py`, `back/app/file_share/fingerprinting.py`, `back/app/file_share/galaris_provider.py`, `back/app/file_share/indexing.py`, `back/app/file_share/managed_files.py`, `back/app/file_share/models.py`, `back/app/file_share/operation_memos.py`, `back/app/file_share/resource_analysis.py`, `back/app/file_share/resource_contracts.py`, `back/app/file_share/resource_description.py`, `back/app/file_share/resource_index_content.py`, `back/app/file_share/resource_index_query.py`, `back/app/file_share/resource_observation.py`, `back/app/file_share/resource_service.py` |
| `app.file_share` | `app.messenger` | `back/app/file_share/browser_policy.py`, `back/app/file_share/catalogue.py`, `back/app/file_share/file_share_service.py` |
| `app.file_share` | `app.process` | `back/app/file_share/galaris_provider.py`, `back/app/file_share/process_provider.py` |
| `app.file_share` | `app.services` | `back/app/file_share/__init__.py`, `back/app/file_share/bridges.py`, `back/app/file_share/catalogue.py`, `back/app/file_share/catalogue_resources.py`, `back/app/file_share/connection_diagnostics.py`, `back/app/file_share/documentation_provider.py`, `back/app/file_share/file_share_service.py`, `back/app/file_share/galaris_provider.py`, `back/app/file_share/indexing.py`, `back/app/file_share/mcp.py`, `back/app/file_share/resource_contracts.py`, `back/app/file_share/resource_observation.py`, `back/app/file_share/thumbnail_service.py`, `back/app/file_share/transport.py` |
| `app.file_share` | `app.skill` | `back/app/file_share/browser.py`, `back/app/file_share/galaris_provider.py`, `back/app/file_share/mcp.py`, `back/app/file_share/skill_provider.py` |
| `app.file_share` | `app.task` | `back/app/file_share/galaris_provider.py`, `back/app/file_share/messenger_transport.py`, `back/app/file_share/resource_index.py`, `back/app/file_share/resource_index_query.py` |
| `app.file_share` | `bridge.affine` | `back/app/file_share/bridges.py` |
| `app.file_share` | `core.authorize` | `back/app/file_share/browser_policy.py`, `back/app/file_share/browser_router.py`, `back/app/file_share/catalogue.py`, `back/app/file_share/document_import.py`, `back/app/file_share/facade.py`, `back/app/file_share/media_access.py`, `back/app/file_share/media_router.py`, `back/app/file_share/router.py` |
| `app.file_share` | `core.database` | `back/app/file_share/browser_policy.py`, `back/app/file_share/browser_router.py`, `back/app/file_share/catalogue.py`, `back/app/file_share/catalogue_resources.py`, `back/app/file_share/document_import.py`, `back/app/file_share/document_rag_cache.py`, `back/app/file_share/enrichment.py`, `back/app/file_share/facade.py`, `back/app/file_share/fingerprinting.py`, `back/app/file_share/indexing.py`, `back/app/file_share/managed_files.py`, `back/app/file_share/media_access.py`, `back/app/file_share/models.py`, `back/app/file_share/operation_memos.py`, `back/app/file_share/resource_description.py`, `back/app/file_share/resource_index.py`, `back/app/file_share/resource_index_query.py`, `back/app/file_share/resource_observation.py`, `back/app/file_share/resource_service.py`, `back/app/file_share/router.py`, `back/app/file_share/thumbnail_service.py` |
| `app.file_share` | `core.dbadmin` | `back/app/file_share/dbadmin.py` |
| `app.file_share` | `core.document` | `back/app/file_share/document_facade.py`, `back/app/file_share/document_retrieval.py`, `back/app/file_share/document_search.py`, `back/app/file_share/mcp.py`, `back/app/file_share/resource_index.py`, `back/app/file_share/thumbnail_service.py` |
| `app.file_share` | `core.i18n` | `back/app/file_share/bridges.py`, `back/app/file_share/file_share_service.py`, `back/app/file_share/messenger_transport.py` |
| `app.file_share` | `core.native_runtime` | `back/app/file_share/native_http_files.py` |
| `app.file_share` | `core.params` | `back/app/file_share/document_import.py`, `back/app/file_share/indexing.py`, `back/app/file_share/managed_files.py`, `back/app/file_share/resource_delivery.py`, `back/app/file_share/resource_index_query.py`, `back/app/file_share/resource_service.py` |
| `app.file_share` | `core.preview` | `back/app/file_share/__init__.py`, `back/app/file_share/browser.py`, `back/app/file_share/catalogue_resources.py`, `back/app/file_share/managed_files.py`, `back/app/file_share/thumbnail_service.py`, `back/app/file_share/web_preview.py` |
| `app.file_share` | `core.secrets` | `back/app/file_share/media_access.py` |
| `app.file_share` | `core.settings` | `back/app/file_share/media_router.py` |
| `app.file_share` | `core.storage` | `back/app/file_share/browser.py`, `back/app/file_share/browser_router.py`, `back/app/file_share/document_facade.py`, `back/app/file_share/document_rag_cache.py`, `back/app/file_share/managed_files.py`, `back/app/file_share/operation_memos.py`, `back/app/file_share/resource_index.py`, `back/app/file_share/resource_index_query.py`, `back/app/file_share/resource_service.py`, `back/app/file_share/router.py` |
| `app.file_share` | `core.user` | `back/app/file_share/browser_policy.py`, `back/app/file_share/browser_router.py`, `back/app/file_share/catalogue.py`, `back/app/file_share/document_folders.py`, `back/app/file_share/document_import.py`, `back/app/file_share/facade.py`, `back/app/file_share/media_access.py` |
| `app.file_share` | `core.util` | `back/app/file_share/browser_router.py`, `back/app/file_share/document_facade.py`, `back/app/file_share/enrichment.py`, `back/app/file_share/fingerprinting.py`, `back/app/file_share/indexing.py`, `back/app/file_share/managed_files.py`, `back/app/file_share/mcp.py`, `back/app/file_share/media_router.py`, `back/app/file_share/messenger_transport.py`, `back/app/file_share/native_http_files.py`, `back/app/file_share/operation_memos.py`, `back/app/file_share/process_provider.py`, `back/app/file_share/resource_index.py`, `back/app/file_share/resource_index_query.py`, `back/app/file_share/resource_service.py`, `back/app/file_share/resource_uri.py`, `back/app/file_share/router.py`, `back/app/file_share/transport.py`, `back/app/file_share/web_transport.py` |
| `app.goal` | `app.agent` | `back/app/goal/__init__.py`, `back/app/goal/context.py`, `back/app/goal/events.py`, `back/app/goal/goal_service.py`, `back/app/goal/hierarchy.py`, `back/app/goal/models.py`, `back/app/goal/retrospective.py`, `back/app/goal/router.py`, `back/app/goal/runner.py` |
| `app.goal` | `app.connection` | `back/app/goal/mcp.py`, `back/app/goal/models.py`, `back/app/goal/resource_facade.py` |
| `app.goal` | `app.llm` | `back/app/goal/evaluation.py`, `back/app/goal/goal_service.py`, `back/app/goal/models.py`, `back/app/goal/runner.py` |
| `app.goal` | `app.messenger` | `back/app/goal/goal_service.py`, `back/app/goal/referrer_wait.py` |
| `app.goal` | `app.process` | `back/app/goal/goal_service.py`, `back/app/goal/mcp.py`, `back/app/goal/router.py`, `back/app/goal/runner.py` |
| `app.goal` | `app.services` | `back/app/goal/access.py`, `back/app/goal/mcp.py` |
| `app.goal` | `app.task` | `back/app/goal/calendar.py`, `back/app/goal/goal_service.py`, `back/app/goal/models.py`, `back/app/goal/referrer_wait.py`, `back/app/goal/resource_facade.py`, `back/app/goal/retrospective.py`, `back/app/goal/runner.py` |
| `app.goal` | `core.authorize` | `back/app/goal/privileges.py`, `back/app/goal/router.py` |
| `app.goal` | `core.database` | `back/app/goal/calendar.py`, `back/app/goal/category_service.py`, `back/app/goal/context.py`, `back/app/goal/events.py`, `back/app/goal/facade.py`, `back/app/goal/goal_service.py`, `back/app/goal/models.py`, `back/app/goal/referrer_wait.py`, `back/app/goal/resource_facade.py`, `back/app/goal/retrospective.py`, `back/app/goal/router.py`, `back/app/goal/runner.py` |
| `app.goal` | `core.dbadmin` | `back/app/goal/dbadmin.py` |
| `app.goal` | `core.i18n` | `back/app/goal/goal_service.py`, `back/app/goal/referrer_wait.py`, `back/app/goal/retrospective.py`, `back/app/goal/router.py`, `back/app/goal/runner.py` |
| `app.goal` | `core.params` | `back/app/goal/facade.py`, `back/app/goal/settings_service.py` |
| `app.goal` | `core.scheduling` | `back/app/goal/__init__.py` |
| `app.goal` | `core.user` | `back/app/goal/category_service.py`, `back/app/goal/events.py`, `back/app/goal/goal_service.py`, `back/app/goal/hierarchy.py`, `back/app/goal/router.py` |
| `app.goal` | `core.util` | `back/app/goal/router.py`, `back/app/goal/schemas.py` |
| `app.harness` | `app.agent` | `back/app/harness/__init__.py`, `back/app/harness/checkpoint.py`, `back/app/harness/checkpoint_policy.py`, `back/app/harness/claude_checkpoint.py`, `back/app/harness/claude_diagnostics.py`, `back/app/harness/claude_driver.py`, `back/app/harness/claude_mcp.py`, `back/app/harness/claude_media.py`, `back/app/harness/claude_runtime.py`, `back/app/harness/claude_tool_discovery.py`, `back/app/harness/contracts.py`, `back/app/harness/conversation.py`, `back/app/harness/conversation_protocol.py`, `back/app/harness/driver.py`, `back/app/harness/executor.py`, `back/app/harness/facade.py`, `back/app/harness/legacy_chat_resume.py`, `back/app/harness/legacy_task_completion.py`, `back/app/harness/mcp_legacy.py`, `back/app/harness/mcp_toolset.py`, `back/app/harness/media.py`, `back/app/harness/native_checkpoint_policy.py`, `back/app/harness/prompt.py`, `back/app/harness/router.py`, `back/app/harness/run_control.py`, `back/app/harness/runtime.py`, `back/app/harness/rust_call_recovery.py`, `back/app/harness/rust_chat_attachments.py`, `back/app/harness/rust_conversation.py`, `back/app/harness/rust_driver.py`, `back/app/harness/rust_effect_wire.py`, `back/app/harness/rust_loop_replay.py`, `back/app/harness/rust_profile.py`, `back/app/harness/rust_reply.py`, `back/app/harness/rust_skills.py`, `back/app/harness/rust_task_admission.py`, `back/app/harness/rust_task_attachments.py`, `back/app/harness/rust_task_creation.py`, `back/app/harness/rust_task_effects.py`, `back/app/harness/rust_task_loop.py`, `back/app/harness/rust_tool_turn.py`, `back/app/harness/task_tool_scope.py` |
| `app.harness` | `app.console` | `back/app/harness/claude_driver.py`, `back/app/harness/executor.py`, `back/app/harness/rust_task_admission.py`, `back/app/harness/rust_task_attachments.py`, `back/app/harness/task_tool_scope.py` |
| `app.harness` | `app.conversation` | `back/app/harness/conversation.py`, `back/app/harness/legacy_chat_resume.py`, `back/app/harness/mcp_toolset.py`, `back/app/harness/rust_conversation.py`, `back/app/harness/rust_reply.py`, `back/app/harness/rust_task_creation.py`, `back/app/harness/rust_tool_turn.py` |
| `app.harness` | `app.file_share` | `back/app/harness/claude_driver.py`, `back/app/harness/claude_media.py`, `back/app/harness/executor.py`, `back/app/harness/legacy_task_completion.py`, `back/app/harness/media.py`, `back/app/harness/runtime.py`, `back/app/harness/rust_chat_attachments.py`, `back/app/harness/rust_task_admission.py`, `back/app/harness/rust_task_attachments.py`, `back/app/harness/rust_task_loop.py`, `back/app/harness/rust_tool_turn.py`, `back/app/harness/task_tool_scope.py` |
| `app.harness` | `app.llm` | `back/app/harness/claude_driver.py`, `back/app/harness/claude_media.py`, `back/app/harness/conversation.py`, `back/app/harness/executor.py`, `back/app/harness/legacy_chat_resume.py`, `back/app/harness/legacy_task_completion.py`, `back/app/harness/mcp_toolset.py`, `back/app/harness/media.py`, `back/app/harness/runtime.py`, `back/app/harness/rust_call_recovery.py`, `back/app/harness/rust_chat_attachments.py`, `back/app/harness/rust_conversation.py`, `back/app/harness/rust_driver.py`, `back/app/harness/rust_profile.py`, `back/app/harness/rust_reply.py`, `back/app/harness/rust_task_admission.py`, `back/app/harness/rust_task_attachments.py`, `back/app/harness/rust_task_creation.py`, `back/app/harness/rust_task_effects.py`, `back/app/harness/rust_task_loop.py`, `back/app/harness/rust_tool_turn.py` |
| `app.harness` | `app.messenger` | `back/app/harness/conversation.py`, `back/app/harness/executor.py`, `back/app/harness/legacy_chat_resume.py` |
| `app.harness` | `app.process` | `back/app/harness/conversation.py`, `back/app/harness/executor.py`, `back/app/harness/rust_task_effects.py`, `back/app/harness/rust_task_loop.py`, `back/app/harness/rust_tool_turn.py` |
| `app.harness` | `app.services` | `back/app/harness/checkpoint.py`, `back/app/harness/claude_checkpoint.py`, `back/app/harness/claude_driver.py`, `back/app/harness/claude_mcp.py`, `back/app/harness/claude_tool_discovery.py`, `back/app/harness/conversation.py`, `back/app/harness/executor.py`, `back/app/harness/legacy_chat_resume.py`, `back/app/harness/legacy_task_completion.py`, `back/app/harness/mcp_legacy.py`, `back/app/harness/mcp_toolset.py`, `back/app/harness/runtime.py`, `back/app/harness/rust_conversation.py`, `back/app/harness/rust_driver.py`, `back/app/harness/rust_task_admission.py`, `back/app/harness/rust_task_creation.py`, `back/app/harness/rust_task_effects.py`, `back/app/harness/rust_task_loop.py`, `back/app/harness/rust_tool_turn.py`, `back/app/harness/task_tool_scope.py` |
| `app.harness` | `app.skill` | `back/app/harness/__init__.py`, `back/app/harness/claude_skills.py`, `back/app/harness/rust_skills.py`, `back/app/harness/skills.py` |
| `app.harness` | `core.authorize` | `back/app/harness/router.py` |
| `app.harness` | `core.database` | `back/app/harness/claude_driver.py`, `back/app/harness/claude_skills.py`, `back/app/harness/claude_tool_discovery.py`, `back/app/harness/conversation.py`, `back/app/harness/executor.py`, `back/app/harness/legacy_task_completion.py`, `back/app/harness/mcp_toolset.py`, `back/app/harness/runtime.py`, `back/app/harness/rust_call_recovery.py`, `back/app/harness/rust_chat_attachments.py`, `back/app/harness/rust_conversation.py`, `back/app/harness/rust_driver.py`, `back/app/harness/rust_reply.py`, `back/app/harness/rust_skills.py`, `back/app/harness/rust_task_attachments.py`, `back/app/harness/rust_task_creation.py`, `back/app/harness/rust_task_effects.py`, `back/app/harness/rust_task_loop.py`, `back/app/harness/rust_tool_turn.py`, `back/app/harness/task_tool_scope.py` |
| `app.harness` | `core.document` | `back/app/harness/media.py` |
| `app.harness` | `core.failure_journal` | `back/app/harness/runtime.py` |
| `app.harness` | `core.i18n` | `back/app/harness/claude_runtime.py`, `back/app/harness/conversation.py`, `back/app/harness/executor.py`, `back/app/harness/media.py`, `back/app/harness/runtime.py`, `back/app/harness/rust_task_creation.py`, `back/app/harness/rust_task_loop.py` |
| `app.harness` | `core.native_runtime` | `back/app/harness/checkpoint_policy.py`, `back/app/harness/legacy_task_completion.py`, `back/app/harness/native_checkpoint_policy.py`, `back/app/harness/rust_conversation.py`, `back/app/harness/rust_driver.py`, `back/app/harness/rust_effect_wire.py`, `back/app/harness/rust_loop_replay.py`, `back/app/harness/rust_profile.py`, `back/app/harness/rust_reply.py`, `back/app/harness/rust_skills.py`, `back/app/harness/rust_task_admission.py`, `back/app/harness/rust_task_creation.py`, `back/app/harness/rust_task_effects.py`, `back/app/harness/rust_task_loop.py`, `back/app/harness/rust_tool_turn.py` |
| `app.harness` | `core.params` | `back/app/harness/claude_driver.py`, `back/app/harness/conversation.py`, `back/app/harness/executor.py`, `back/app/harness/media.py`, `back/app/harness/runtime.py`, `back/app/harness/rust_chat_attachments.py`, `back/app/harness/rust_conversation.py`, `back/app/harness/rust_task_attachments.py`, `back/app/harness/rust_task_loop.py` |
| `app.harness` | `core.util` | `back/app/harness/claude_checkpoint.py`, `back/app/harness/claude_mcp.py`, `back/app/harness/claude_runtime.py`, `back/app/harness/mcp_toolset.py`, `back/app/harness/native_checkpoint_policy.py`, `back/app/harness/rust_chat_attachments.py`, `back/app/harness/rust_conversation.py`, `back/app/harness/rust_driver.py`, `back/app/harness/rust_task_loop.py`, `back/app/harness/rust_tool_turn.py`, `back/app/harness/tool_results.py` |
| `app.harnesses` | `app.agent` | `back/app/harnesses/agent_adapter.py`, `back/app/harnesses/agent_driver.py`, `back/app/harnesses/checkpoint_policy.py`, `back/app/harnesses/configuration.py`, `back/app/harnesses/contracts.py`, `back/app/harnesses/driver.py`, `back/app/harnesses/facade.py`, `back/app/harnesses/mcp.py`, `back/app/harnesses/models.py`, `back/app/harnesses/openai_client.py`, `back/app/harnesses/openai_provider.py`, `back/app/harnesses/router.py`, `back/app/harnesses/service.py`, `back/app/harnesses/skill_sync.py`, `back/app/harnesses/supervision.py` |
| `app.harnesses` | `app.services` | `back/app/harnesses/driver.py`, `back/app/harnesses/mcp.py`, `back/app/harnesses/openai_client.py` |
| `app.harnesses` | `core.authorize` | `back/app/harnesses/router.py` |
| `app.harnesses` | `core.database` | `back/app/harnesses/configuration.py`, `back/app/harnesses/models.py`, `back/app/harnesses/service.py`, `back/app/harnesses/skill_sync.py` |
| `app.harnesses` | `core.dbadmin` | `back/app/harnesses/dbadmin.py` |
| `app.harnesses` | `core.params` | `back/app/harnesses/openai_client.py`, `back/app/harnesses/service.py` |
| `app.harnesses` | `core.util` | `back/app/harnesses/driver.py`, `back/app/harnesses/service.py` |
| `app.image` | `app.file_share` | `back/app/image/mcp.py` |
| `app.image` | `app.llm` | `back/app/image/image_service.py`, `back/app/image/mcp.py` |
| `app.image` | `app.services` | `back/app/image/mcp.py` |
| `app.image` | `core.document` | `back/app/image/mcp.py` |
| `app.image` | `core.i18n` | `back/app/image/image_service.py`, `back/app/image/mcp.py`, `back/app/image/transport.py` |
| `app.image` | `core.util` | `back/app/image/image_service.py`, `back/app/image/mcp.py`, `back/app/image/transport.py` |
| `app.incident` | `app.services` | `back/app/incident/mcp.py` |
| `app.incident` | `core.authorize` | `back/app/incident/router.py` |
| `app.incident` | `core.database` | `back/app/incident/models.py`, `back/app/incident/native_storage.py`, `back/app/incident/retention.py`, `back/app/incident/service.py` |
| `app.incident` | `core.failure_journal` | `back/app/incident/__init__.py`, `back/app/incident/contracts.py`, `back/app/incident/service.py` |
| `app.incident` | `core.native_runtime` | `back/app/incident/native_storage.py` |
| `app.incident` | `core.params` | `back/app/incident/retention.py` |
| `app.incident` | `core.util` | `back/app/incident/native_storage.py` |
| `app.lab` | `app.agent` | `back/app/lab/contracts.py`, `back/app/lab/dispatcher_evaluation_service.py`, `back/app/lab/evaluation_service.py`, `back/app/lab/evidence_service.py`, `back/app/lab/executor_prompt_service.py`, `back/app/lab/mechanism_evaluation_service.py`, `back/app/lab/mechanism_registry.py`, `back/app/lab/objective_checks.py`, `back/app/lab/operation_execution.py`, `back/app/lab/operations.py`, `back/app/lab/process_evaluation.py`, `back/app/lab/process_evaluation_router.py`, `back/app/lab/router.py`, `back/app/lab/schemas.py` |
| `app.lab` | `app.connection` | `back/app/lab/mcp_access.py`, `back/app/lab/mechanism_evaluation_service.py`, `back/app/lab/operations.py`, `back/app/lab/process_evaluation.py` |
| `app.lab` | `app.conversation` | `back/app/lab/mechanism_evaluation_service.py`, `back/app/lab/operations.py` |
| `app.lab` | `app.dataset` | `back/app/lab/process_evaluation.py`, `back/app/lab/process_evaluation_router.py` |
| `app.lab` | `app.dream` | `back/app/lab/contracts.py`, `back/app/lab/mechanism_evaluation_service.py`, `back/app/lab/mechanism_registry.py`, `back/app/lab/run_inference.py`, `back/app/lab/schemas.py`, `back/app/lab/synthetic_service.py` |
| `app.lab` | `app.goal` | `back/app/lab/mechanism_evaluation_service.py`, `back/app/lab/mechanism_registry.py` |
| `app.lab` | `app.llm` | `back/app/lab/analysis_service.py`, `back/app/lab/cost_report.py`, `back/app/lab/dispatcher_evaluation_service.py`, `back/app/lab/evaluation_service.py`, `back/app/lab/evidence_service.py`, `back/app/lab/inference_profile.py`, `back/app/lab/judgment_service.py`, `back/app/lab/mechanism_evaluation_service.py`, `back/app/lab/mechanism_registry.py`, `back/app/lab/operation_execution.py`, `back/app/lab/operation_worker.py`, `back/app/lab/operations.py`, `back/app/lab/process_evaluation.py`, `back/app/lab/run_claims.py`, `back/app/lab/run_inference.py`, `back/app/lab/synthetic_service.py` |
| `app.lab` | `app.memory` | `back/app/lab/mechanism_evaluation_service.py` |
| `app.lab` | `app.messenger` | `back/app/lab/mechanism_evaluation_service.py`, `back/app/lab/operations.py` |
| `app.lab` | `app.process` | `back/app/lab/evidence_service.py`, `back/app/lab/mechanism_evaluation_service.py`, `back/app/lab/process_evaluation.py` |
| `app.lab` | `app.services` | `back/app/lab/evidence_service.py`, `back/app/lab/mcp.py`, `back/app/lab/mcp_access.py`, `back/app/lab/mcp_service.py`, `back/app/lab/mechanism_registry.py`, `back/app/lab/operation_execution.py`, `back/app/lab/operation_worker.py`, `back/app/lab/operations.py`, `back/app/lab/run_claims.py` |
| `app.lab` | `app.skill` | `back/app/lab/evidence_service.py` |
| `app.lab` | `app.task` | `back/app/lab/dispatcher_evaluation_service.py`, `back/app/lab/evaluation_service.py`, `back/app/lab/evidence_service.py`, `back/app/lab/judgment_service.py`, `back/app/lab/mechanism_evaluation_service.py`, `back/app/lab/operations.py` |
| `app.lab` | `app.topic` | `back/app/lab/contracts.py`, `back/app/lab/mechanism_evaluation_service.py`, `back/app/lab/mechanism_registry.py`, `back/app/lab/schemas.py`, `back/app/lab/synthetic_service.py` |
| `app.lab` | `app.voice` | `back/app/lab/mechanism_evaluation_service.py` |
| `app.lab` | `core.authorize` | `back/app/lab/access.py`, `back/app/lab/assertions.py`, `back/app/lab/process_evaluation_router.py`, `back/app/lab/router.py` |
| `app.lab` | `core.database` | `back/app/lab/agent_review_service.py`, `back/app/lab/capture_service.py`, `back/app/lab/comparison_evidence.py`, `back/app/lab/comparison_service.py`, `back/app/lab/comparison_summary.py`, `back/app/lab/cost_report.py`, `back/app/lab/dataset_counts.py`, `back/app/lab/diagnosis_service.py`, `back/app/lab/dispatcher_evaluation_service.py`, `back/app/lab/evaluation_service.py`, `back/app/lab/evidence_service.py`, `back/app/lab/human_review_service.py`, `back/app/lab/judge_repeatability.py`, `back/app/lab/judgment_service.py`, `back/app/lab/mcp_access.py`, `back/app/lab/mcp_service.py`, `back/app/lab/mechanism_evaluation_service.py`, `back/app/lab/models.py`, `back/app/lab/operation_execution.py`, `back/app/lab/operation_models.py`, `back/app/lab/operation_store.py`, `back/app/lab/operation_worker.py`, `back/app/lab/operations.py`, `back/app/lab/process_evaluation.py`, `back/app/lab/process_evaluation_models.py`, `back/app/lab/run_claims.py`, `back/app/lab/run_lease.py`, `back/app/lab/run_publication.py`, `back/app/lab/synthetic_service.py`, `back/app/lab/transactions.py` |
| `app.lab` | `core.i18n` | `back/app/lab/analysis_service.py`, `back/app/lab/diagnosis_service.py`, `back/app/lab/dispatcher_evaluation_service.py`, `back/app/lab/evaluation_service.py`, `back/app/lab/human_review_service.py`, `back/app/lab/judgment_service.py`, `back/app/lab/mechanism_evaluation_service.py`, `back/app/lab/router.py`, `back/app/lab/synthetic_service.py` |
| `app.lab` | `core.params` | `back/app/lab/evidence_service.py`, `back/app/lab/executor_prompt_service.py` |
| `app.lab` | `core.scheduling` | `back/app/lab/__init__.py` |
| `app.lab` | `core.user` | `back/app/lab/human_review_service.py`, `back/app/lab/operations.py`, `back/app/lab/process_evaluation.py` |
| `app.lab` | `core.util` | `back/app/lab/mechanism_registry.py`, `back/app/lab/synthetic_service.py` |
| `app.llm` | `app.agent` | `back/app/llm/anthropic_router.py`, `back/app/llm/anthropic_service.py`, `back/app/llm/call_admission.py`, `back/app/llm/call_router.py`, `back/app/llm/contracts.py`, `back/app/llm/dataset_usage.py`, `back/app/llm/decision_service.py`, `back/app/llm/events.py`, `back/app/llm/facade.py`, `back/app/llm/inference_execution.py`, `back/app/llm/inference_facade.py`, `back/app/llm/inference_journal.py`, `back/app/llm/inference_lifecycle.py`, `back/app/llm/inference_reader.py`, `back/app/llm/inference_store.py`, `back/app/llm/legacy_chat_reply.py`, `back/app/llm/llm_call_service.py`, `back/app/llm/llm_service.py`, `back/app/llm/mcp.py`, `back/app/llm/profile_fallback.py`, `back/app/llm/protocol_inference.py`, `back/app/llm/proxy_service.py`, `back/app/llm/runtime_correlation.py`, `back/app/llm/rust_chat.py`, `back/app/llm/rust_conversation.py`, `back/app/llm/rust_recording_tools.py`, `back/app/llm/rust_responses.py`, `back/app/llm/rust_structured_provider.py`, `back/app/llm/rust_wire.py`, `back/app/llm/text_inference.py`, `back/app/llm/tts_service.py` |
| `app.llm` | `app.connection` | `back/app/llm/events.py`, `back/app/llm/llm_call_service.py` |
| `app.llm` | `app.conversation` | `back/app/llm/budget.py`, `back/app/llm/call_admission.py`, `back/app/llm/cost_report.py`, `back/app/llm/embedded_runtime.py`, `back/app/llm/events.py`, `back/app/llm/facade.py`, `back/app/llm/inference_store.py`, `back/app/llm/llm_call_service.py`, `back/app/llm/runtime_correlation.py`, `back/app/llm/subscription_policy.py` |
| `app.llm` | `app.file_share` | `back/app/llm/document_analysis.py`, `back/app/llm/document_evidence.py`, `back/app/llm/document_service.py` |
| `app.llm` | `app.mcp` | `back/app/llm/anthropic_router.py`, `back/app/llm/call_router.py` |
| `app.llm` | `app.messenger` | `back/app/llm/budget.py`, `back/app/llm/call_admission.py`, `back/app/llm/events.py`, `back/app/llm/llm_call_service.py`, `back/app/llm/subscription_policy.py` |
| `app.llm` | `app.process` | `back/app/llm/anthropic_router.py`, `back/app/llm/call_router.py`, `back/app/llm/events.py`, `back/app/llm/llm_call_service.py`, `back/app/llm/mcp.py`, `back/app/llm/runtime_correlation.py`, `back/app/llm/subscription_policy.py` |
| `app.llm` | `app.services` | `back/app/llm/anthropic_router.py`, `back/app/llm/call_router.py`, `back/app/llm/document_service.py`, `back/app/llm/mcp.py`, `back/app/llm/runtime_correlation.py` |
| `app.llm` | `app.task` | `back/app/llm/embedded_runtime.py`, `back/app/llm/events.py`, `back/app/llm/inference_store.py`, `back/app/llm/llm_call_service.py`, `back/app/llm/mcp.py`, `back/app/llm/proxy_service.py`, `back/app/llm/retention.py`, `back/app/llm/runtime_correlation.py`, `back/app/llm/subscription_policy.py` |
| `app.llm` | `core.authorize` | `back/app/llm/anthropic_router.py`, `back/app/llm/budget_router.py`, `back/app/llm/call_router.py`, `back/app/llm/dataset_usage.py`, `back/app/llm/personal_router.py`, `back/app/llm/profile_inference_router.py`, `back/app/llm/profile_router.py`, `back/app/llm/provider_router.py` |
| `app.llm` | `core.database` | `back/app/llm/anthropic_router.py`, `back/app/llm/budget.py`, `back/app/llm/budget_models.py`, `back/app/llm/budget_router.py`, `back/app/llm/call_admission.py`, `back/app/llm/call_lifecycle.py`, `back/app/llm/call_router.py`, `back/app/llm/capacity_notifications.py`, `back/app/llm/cost_report.py`, `back/app/llm/dataset_usage.py`, `back/app/llm/document_evidence.py`, `back/app/llm/document_service.py`, `back/app/llm/document_store.py`, `back/app/llm/events.py`, `back/app/llm/facade.py`, `back/app/llm/inference_execution.py`, `back/app/llm/inference_journal.py`, `back/app/llm/inference_lifecycle.py`, `back/app/llm/inference_notifications.py`, `back/app/llm/inference_reader.py`, `back/app/llm/inference_store.py`, `back/app/llm/inference_transport.py`, `back/app/llm/legacy_chat_reply.py`, `back/app/llm/legacy_inference.py`, `back/app/llm/llm_call_service.py`, `back/app/llm/llm_provider_service.py`, `back/app/llm/llm_service.py`, `back/app/llm/mcp.py`, `back/app/llm/models.py`, `back/app/llm/personal_service.py`, `back/app/llm/pricing_sync.py`, `back/app/llm/profile_gateway.py`, `back/app/llm/profile_models.py`, `back/app/llm/profile_service.py`, `back/app/llm/protocol_inference.py`, `back/app/llm/provider_models.py`, `back/app/llm/provider_permits.py`, `back/app/llm/proxy_service.py`, `back/app/llm/retention.py`, `back/app/llm/rust_chat.py`, `back/app/llm/rust_conversation.py`, `back/app/llm/rust_responses.py`, `back/app/llm/rust_structured.py`, `back/app/llm/rust_structured_provider.py`, `back/app/llm/rust_text.py`, `back/app/llm/subscription_policy.py`, `back/app/llm/task_fallback.py` |
| `app.llm` | `core.dbadmin` | `back/app/llm/dbadmin.py` |
| `app.llm` | `core.document` | `back/app/llm/document_analysis.py`, `back/app/llm/document_budget.py`, `back/app/llm/document_input.py`, `back/app/llm/document_rag.py` |
| `app.llm` | `core.failure_journal` | `back/app/llm/call_lifecycle.py`, `back/app/llm/llm_call_service.py` |
| `app.llm` | `core.i18n` | `back/app/llm/anthropic_router.py`, `back/app/llm/anthropic_service.py`, `back/app/llm/budget_router.py`, `back/app/llm/call_admission.py`, `back/app/llm/call_router.py`, `back/app/llm/llm_call_service.py`, `back/app/llm/llm_provider_service.py`, `back/app/llm/llm_service.py`, `back/app/llm/personal_router.py`, `back/app/llm/profile_gateway.py`, `back/app/llm/profile_inference_router.py`, `back/app/llm/profile_router.py`, `back/app/llm/profile_service.py`, `back/app/llm/provider_quota.py`, `back/app/llm/provider_router.py`, `back/app/llm/proxy_service.py`, `back/app/llm/runtime_correlation.py`, `back/app/llm/subscription_policy.py` |
| `app.llm` | `core.native_runtime` | `back/app/llm/call_admission.py`, `back/app/llm/call_lifecycle.py`, `back/app/llm/facade.py`, `back/app/llm/inference_compatibility.py`, `back/app/llm/inference_journal.py`, `back/app/llm/inference_lifecycle.py`, `back/app/llm/inference_reader.py`, `back/app/llm/legacy_chat_reply.py`, `back/app/llm/legacy_inference.py`, `back/app/llm/native_provider_profile.py`, `back/app/llm/openai_profile.py`, `back/app/llm/protocol_inference.py`, `back/app/llm/provider_wire_profile.py`, `back/app/llm/rust_chat.py`, `back/app/llm/rust_conversation.py`, `back/app/llm/rust_recording_tools.py`, `back/app/llm/rust_responses.py`, `back/app/llm/rust_structured.py`, `back/app/llm/rust_structured_provider.py`, `back/app/llm/rust_task_objective.py`, `back/app/llm/rust_text.py`, `back/app/llm/rust_wire.py` |
| `app.llm` | `core.params` | `back/app/llm/call_admission.py`, `back/app/llm/call_deadline.py`, `back/app/llm/dbadmin.py`, `back/app/llm/llm_call_service.py`, `back/app/llm/profile_service.py`, `back/app/llm/retention.py`, `back/app/llm/rust_chat.py`, `back/app/llm/rust_structured.py` |
| `app.llm` | `core.scheduling` | `back/app/llm/__init__.py` |
| `app.llm` | `core.team` | `back/app/llm/budget_router.py` |
| `app.llm` | `core.user` | `back/app/llm/anthropic_router.py`, `back/app/llm/budget_router.py`, `back/app/llm/call_router.py`, `back/app/llm/dataset_usage.py`, `back/app/llm/document_service.py`, `back/app/llm/events.py`, `back/app/llm/inference_execution.py`, `back/app/llm/llm_call_service.py`, `back/app/llm/llm_provider_service.py`, `back/app/llm/personal_router.py`, `back/app/llm/profile_inference.py`, `back/app/llm/subscription_policy.py` |
| `app.llm` | `core.util` | `back/app/llm/call_admission.py`, `back/app/llm/call_lifecycle.py`, `back/app/llm/document_analysis.py`, `back/app/llm/document_input.py`, `back/app/llm/document_rag.py`, `back/app/llm/document_responses.py`, `back/app/llm/embedded_runtime.py`, `back/app/llm/embedding_service.py`, `back/app/llm/generation_capacity.py`, `back/app/llm/handlers/openai_compatible.py`, `back/app/llm/image_generation_service.py`, `back/app/llm/image_trace.py`, `back/app/llm/inference_execution.py`, `back/app/llm/inference_journal.py`, `back/app/llm/inference_lifecycle.py`, `back/app/llm/inference_reader.py`, `back/app/llm/legacy_chat_reply.py`, `back/app/llm/llm_call_service.py`, `back/app/llm/llm_provider_service.py`, `back/app/llm/media_facade.py`, `back/app/llm/media_transport.py`, `back/app/llm/message_cleanup.py`, `back/app/llm/native_responses_route.py`, `back/app/llm/personal_service.py`, `back/app/llm/pricing_sync.py`, `back/app/llm/protocol_inference.py`, `back/app/llm/provider_quota.py`, `back/app/llm/provider_wire_profile.py`, `back/app/llm/proxy_service.py`, `back/app/llm/responses_stream.py`, `back/app/llm/responses_trace.py`, `back/app/llm/round_attachment_contract.py`, `back/app/llm/runtime_correlation.py`, `back/app/llm/rust_chat.py`, `back/app/llm/rust_conversation.py`, `back/app/llm/rust_recording_tools.py`, `back/app/llm/rust_structured.py`, `back/app/llm/rust_structured_provider.py`, `back/app/llm/rust_text.py`, `back/app/llm/rust_wire.py`, `back/app/llm/task_attachment_contract.py`, `back/app/llm/trace.py`, `back/app/llm/transcription_service.py`, `back/app/llm/tts_service.py` |
| `app.mcp` | `app.agent` | `back/app/mcp/router.py` |
| `app.mcp` | `app.services` | `back/app/mcp/router.py`, `back/app/mcp/runtime_adapter.py` |
| `app.mcp` | `core.authorize` | `back/app/mcp/router.py` |
| `app.mcp` | `core.database` | `back/app/mcp/models.py`, `back/app/mcp/router.py`, `back/app/mcp/runtime_adapter.py`, `back/app/mcp/service.py` |
| `app.mcp` | `core.i18n` | `back/app/mcp/router.py` |
| `app.mcp` | `core.user` | `back/app/mcp/router.py` |
| `app.mcp` | `core.util` | `back/app/mcp/models.py`, `back/app/mcp/service.py` |
| `app.memory` | `app.agent` | `back/app/memory/access.py`, `back/app/memory/assertions.py`, `back/app/memory/automation.py`, `back/app/memory/bootstrap.py`, `back/app/memory/conversation_summary.py`, `back/app/memory/dream_actions.py`, `back/app/memory/events.py`, `back/app/memory/graph_state.py`, `back/app/memory/router.py`, `back/app/memory/service.py`, `back/app/memory/source_projection.py` |
| `app.memory` | `app.conversation` | `back/app/memory/link_reconciliation.py`, `back/app/memory/recall_scope.py`, `back/app/memory/service.py` |
| `app.memory` | `app.document` | `back/app/memory/access.py`, `back/app/memory/acquisition_service.py`, `back/app/memory/admission.py`, `back/app/memory/attachment_analysis.py`, `back/app/memory/attachment_description.py`, `back/app/memory/automation.py`, `back/app/memory/bootstrap.py`, `back/app/memory/document_projection.py`, `back/app/memory/document_structure.py`, `back/app/memory/dream_actions.py`, `back/app/memory/facade.py`, `back/app/memory/maintenance.py`, `back/app/memory/models.py`, `back/app/memory/router.py`, `back/app/memory/schemas.py`, `back/app/memory/semantic_index.py`, `back/app/memory/service.py`, `back/app/memory/source_access.py` |
| `app.memory` | `app.goal` | `back/app/memory/bootstrap.py`, `back/app/memory/link_reconciliation.py`, `back/app/memory/source_projection.py` |
| `app.memory` | `app.llm` | `back/app/memory/__init__.py`, `back/app/memory/acquisition_service.py`, `back/app/memory/conversation_summary.py`, `back/app/memory/embedding.py` |
| `app.memory` | `app.process` | `back/app/memory/link_reconciliation.py`, `back/app/memory/process_projection.py` |
| `app.memory` | `app.services` | `back/app/memory/mcp.py` |
| `app.memory` | `app.task` | `back/app/memory/automation.py`, `back/app/memory/link_reconciliation.py`, `back/app/memory/mcp.py`, `back/app/memory/recall_scope.py`, `back/app/memory/service.py` |
| `app.memory` | `app.topic` | `back/app/memory/link_reconciliation.py` |
| `app.memory` | `app.voice` | `back/app/memory/automation.py` |
| `app.memory` | `core.authorize` | `back/app/memory/assertions.py`, `back/app/memory/router.py` |
| `app.memory` | `core.database` | `back/app/memory/access.py`, `back/app/memory/acquisition_service.py`, `back/app/memory/admission.py`, `back/app/memory/agenda.py`, `back/app/memory/attachment_analysis.py`, `back/app/memory/attachment_description.py`, `back/app/memory/automation.py`, `back/app/memory/catalogue_projection.py`, `back/app/memory/contact_directory.py`, `back/app/memory/deduplication.py`, `back/app/memory/document_projection.py`, `back/app/memory/document_structure.py`, `back/app/memory/dream_actions.py`, `back/app/memory/events.py`, `back/app/memory/facade.py`, `back/app/memory/graph_state.py`, `back/app/memory/html_migration.py`, `back/app/memory/inline_content.py`, `back/app/memory/library_queries.py`, `back/app/memory/link_reconciliation.py`, `back/app/memory/maintenance.py`, `back/app/memory/media_analysis.py`, `back/app/memory/messenger_contact.py`, `back/app/memory/models.py`, `back/app/memory/native_content.py`, `back/app/memory/process_projection.py`, `back/app/memory/query_policy.py`, `back/app/memory/retrieval.py`, `back/app/memory/semantic_index.py`, `back/app/memory/service.py`, `back/app/memory/source_access.py`, `back/app/memory/source_projection.py`, `back/app/memory/topic_maintenance.py`, `back/app/memory/topic_ranking.py`, `back/app/memory/urls.py`, `back/app/memory/usage.py`, `back/app/memory/vector.py` |
| `app.memory` | `core.dbadmin` | `back/app/memory/dbadmin.py`, `back/app/memory/html_migration.py` |
| `app.memory` | `core.i18n` | `back/app/memory/automation.py`, `back/app/memory/mcp.py` |
| `app.memory` | `core.params` | `back/app/memory/acquisition_service.py`, `back/app/memory/automation.py`, `back/app/memory/bootstrap.py`, `back/app/memory/contact_policy.py`, `back/app/memory/context.py`, `back/app/memory/deduplication.py`, `back/app/memory/facade.py`, `back/app/memory/maintenance.py`, `back/app/memory/retrieval.py`, `back/app/memory/router.py`, `back/app/memory/service.py` |
| `app.memory` | `core.storage` | `back/app/memory/__init__.py`, `back/app/memory/attachment_analysis.py`, `back/app/memory/attachment_description.py`, `back/app/memory/automation.py`, `back/app/memory/catalogue_projection.py`, `back/app/memory/contracts.py`, `back/app/memory/document_structure.py`, `back/app/memory/html_migration.py`, `back/app/memory/inline_content.py`, `back/app/memory/native_content.py`, `back/app/memory/semantic_index.py`, `back/app/memory/service.py`, `back/app/memory/source_projection.py`, `back/app/memory/storage_reconciliation.py` |
| `app.memory` | `core.team` | `back/app/memory/bootstrap.py` |
| `app.memory` | `core.user` | `back/app/memory/access.py`, `back/app/memory/contact_directory.py`, `back/app/memory/events.py`, `back/app/memory/maintenance.py`, `back/app/memory/router.py`, `back/app/memory/service.py` |
| `app.memory` | `core.util` | `back/app/memory/acquisition_service.py`, `back/app/memory/agenda.py`, `back/app/memory/attachment_analysis.py`, `back/app/memory/attachment_description.py`, `back/app/memory/catalogue_projection.py`, `back/app/memory/contact_policy.py`, `back/app/memory/context.py`, `back/app/memory/document_structure.py`, `back/app/memory/file_facade.py`, `back/app/memory/html_migration.py`, `back/app/memory/maintenance.py`, `back/app/memory/models.py`, `back/app/memory/passages.py`, `back/app/memory/relevance.py`, `back/app/memory/router.py`, `back/app/memory/service.py`, `back/app/memory/source_chronology.py`, `back/app/memory/source_projection.py`, `back/app/memory/storage_reconciliation.py`, `back/app/memory/temporal.py`, `back/app/memory/topic_maintenance.py` |
| `app.messenger` | `app.agent` | `back/app/messenger/agent_identity.py`, `back/app/messenger/contact_access.py`, `back/app/messenger/mcp.py`, `back/app/messenger/native_facade.py`, `back/app/messenger/native_resources.py`, `back/app/messenger/permission_router.py`, `back/app/messenger/permissions.py`, `back/app/messenger/router.py`, `back/app/messenger/schemas.py`, `back/app/messenger/service.py`, `back/app/messenger/session.py` |
| `app.messenger` | `app.connection` | `back/app/messenger/configuration.py`, `back/app/messenger/connection_diagnostics.py`, `back/app/messenger/contact_access.py`, `back/app/messenger/contact_memory.py`, `back/app/messenger/directory.py`, `back/app/messenger/ingest.py`, `back/app/messenger/interactions.py`, `back/app/messenger/journal.py`, `back/app/messenger/mcp.py`, `back/app/messenger/native_facade.py`, `back/app/messenger/native_interactions.py`, `back/app/messenger/service.py`, `back/app/messenger/session.py` |
| `app.messenger` | `app.conversation` | `back/app/messenger/contact_memory.py`, `back/app/messenger/journal.py`, `back/app/messenger/service.py` |
| `app.messenger` | `app.file_share` | `back/app/messenger/journal.py`, `back/app/messenger/link_preview.py`, `back/app/messenger/mcp.py`, `back/app/messenger/native_resources.py` |
| `app.messenger` | `app.llm` | `back/app/messenger/ingest.py`, `back/app/messenger/mcp.py` |
| `app.messenger` | `app.memory` | `back/app/messenger/agent_identity.py`, `back/app/messenger/contact_memory.py`, `back/app/messenger/service.py` |
| `app.messenger` | `app.services` | `back/app/messenger/__init__.py`, `back/app/messenger/configuration.py`, `back/app/messenger/connection_diagnostics.py`, `back/app/messenger/contact_access.py`, `back/app/messenger/contact_memory.py`, `back/app/messenger/contracts.py`, `back/app/messenger/directory.py`, `back/app/messenger/interactions.py`, `back/app/messenger/journal.py`, `back/app/messenger/mcp.py`, `back/app/messenger/native_facade.py`, `back/app/messenger/native_interactions.py`, `back/app/messenger/service.py`, `back/app/messenger/session.py`, `back/app/messenger/user_service.py` |
| `app.messenger` | `app.task` | `back/app/messenger/contact_memory.py`, `back/app/messenger/inbound.py`, `back/app/messenger/mcp.py`, `back/app/messenger/service.py` |
| `app.messenger` | `core.authorize` | `back/app/messenger/interactions.py`, `back/app/messenger/native_resources.py`, `back/app/messenger/permission_router.py`, `back/app/messenger/permissions.py`, `back/app/messenger/router.py` |
| `app.messenger` | `core.database` | `back/app/messenger/configuration.py`, `back/app/messenger/contact_access.py`, `back/app/messenger/contact_memory.py`, `back/app/messenger/dbadmin.py`, `back/app/messenger/events.py`, `back/app/messenger/facade.py`, `back/app/messenger/inbound.py`, `back/app/messenger/ingest.py`, `back/app/messenger/interactions.py`, `back/app/messenger/journal.py`, `back/app/messenger/mcp.py`, `back/app/messenger/models.py`, `back/app/messenger/native_facade.py`, `back/app/messenger/native_interactions.py`, `back/app/messenger/native_resources.py`, `back/app/messenger/permissions.py`, `back/app/messenger/room_service.py`, `back/app/messenger/service.py`, `back/app/messenger/session.py`, `back/app/messenger/user_service.py`, `back/app/messenger/voice_journal.py` |
| `app.messenger` | `core.dbadmin` | `back/app/messenger/dbadmin.py`, `back/app/messenger/legacy_admission.py` |
| `app.messenger` | `core.document` | `back/app/messenger/ingest.py` |
| `app.messenger` | `core.i18n` | `back/app/messenger/ingest.py`, `back/app/messenger/interactions.py`, `back/app/messenger/mcp.py`, `back/app/messenger/native_facade.py`, `back/app/messenger/native_interactions.py`, `back/app/messenger/permissions.py`, `back/app/messenger/service.py` |
| `app.messenger` | `core.native_runtime` | `back/app/messenger/dbadmin.py` |
| `app.messenger` | `core.params` | `back/app/messenger/configuration.py`, `back/app/messenger/facade.py`, `back/app/messenger/ingest.py`, `back/app/messenger/link_preview.py`, `back/app/messenger/mcp.py`, `back/app/messenger/service.py`, `back/app/messenger/session.py` |
| `app.messenger` | `core.storage` | `back/app/messenger/journal.py`, `back/app/messenger/native_facade.py` |
| `app.messenger` | `core.user` | `back/app/messenger/interactions.py`, `back/app/messenger/native_facade.py`, `back/app/messenger/native_resources.py`, `back/app/messenger/permission_router.py`, `back/app/messenger/permissions.py` |
| `app.messenger` | `core.util` | `back/app/messenger/ingest.py`, `back/app/messenger/interface.py`, `back/app/messenger/link_preview.py` |
| `app.multimedia` | `app.agent` | `back/app/multimedia/generation_execution.py`, `back/app/multimedia/router.py` |
| `app.multimedia` | `app.audio` | `back/app/multimedia/transcripts.py` |
| `app.multimedia` | `app.file_share` | `back/app/multimedia/delivery.py`, `back/app/multimedia/generation_execution.py`, `back/app/multimedia/provider_results.py`, `back/app/multimedia/service.py`, `back/app/multimedia/transcripts.py`, `back/app/multimedia/video_frames.py` |
| `app.multimedia` | `app.llm` | `back/app/multimedia/generation_execution.py`, `back/app/multimedia/generation_service.py`, `back/app/multimedia/generation_worker.py`, `back/app/multimedia/mcp.py`, `back/app/multimedia/provider_results.py`, `back/app/multimedia/service.py`, `back/app/multimedia/transcripts.py`, `back/app/multimedia/video_frames.py` |
| `app.multimedia` | `app.services` | `back/app/multimedia/generation_service.py`, `back/app/multimedia/generation_worker.py`, `back/app/multimedia/mcp.py`, `back/app/multimedia/service.py` |
| `app.multimedia` | `core.authorize` | `back/app/multimedia/router.py` |
| `app.multimedia` | `core.database` | `back/app/multimedia/delivery.py`, `back/app/multimedia/generation_execution.py`, `back/app/multimedia/generation_service.py`, `back/app/multimedia/generation_store.py`, `back/app/multimedia/generation_worker.py`, `back/app/multimedia/models.py`, `back/app/multimedia/provider_results.py`, `back/app/multimedia/router.py` |
| `app.multimedia` | `core.user` | `back/app/multimedia/generation_service.py` |
| `app.multimedia` | `core.util` | `back/app/multimedia/generation_execution.py`, `back/app/multimedia/generation_worker.py`, `back/app/multimedia/provider_results.py`, `back/app/multimedia/service.py`, `back/app/multimedia/video_frames.py` |
| `app.onboarding` | `app.agent` | `back/app/onboarding/router.py`, `back/app/onboarding/services.py` |
| `app.onboarding` | `app.connection` | `back/app/onboarding/services.py` |
| `app.onboarding` | `app.llm` | `back/app/onboarding/services.py` |
| `app.onboarding` | `app.messenger` | `back/app/onboarding/services.py` |
| `app.onboarding` | `app.process` | `back/app/onboarding/services.py` |
| `app.onboarding` | `app.services` | `back/app/onboarding/services.py` |
| `app.onboarding` | `app.skill` | `back/app/onboarding/services.py` |
| `app.onboarding` | `core.authorize` | `back/app/onboarding/router.py` |
| `app.onboarding` | `core.database` | `back/app/onboarding/router.py`, `back/app/onboarding/services.py` |
| `app.onboarding` | `core.params` | `back/app/onboarding/router.py` |
| `app.onboarding` | `core.user` | `back/app/onboarding/router.py` |
| `app.plugin` | `app.services` | `back/app/plugin/bundles.py`, `back/app/plugin/service.py` |
| `app.plugin` | `core.authorize` | `back/app/plugin/router.py` |
| `app.plugin` | `core.database` | `back/app/plugin/models.py`, `back/app/plugin/native_registry.py` |
| `app.plugin` | `core.native_runtime` | `back/app/plugin/native_preview.py`, `back/app/plugin/native_registry.py`, `back/app/plugin/native_verification.py`, `back/app/plugin/publication.py`, `back/app/plugin/remote_catalog.py` |
| `app.plugin` | `core.preview` | `back/app/plugin/native_preview.py` |
| `app.plugin` | `core.secrets` | `back/app/plugin/runtime.py` |
| `app.plugin` | `core.update_diagnostics` | `back/app/plugin/service.py` |
| `app.plugin` | `core.user` | `back/app/plugin/native_registry.py` |
| `app.plugin` | `core.util` | `back/app/plugin/runtime.py` |
| `app.process` | `app.agent` | `back/app/process/catalogue.py`, `back/app/process/dataset_usage.py`, `back/app/process/events.py`, `back/app/process/facade.py`, `back/app/process/input_editing.py`, `back/app/process/input_preparation.py`, `back/app/process/input_provenance.py`, `back/app/process/mcp.py`, `back/app/process/native_access.py`, `back/app/process/native_actors.py`, `back/app/process/native_definitions.py`, `back/app/process/native_router.py`, `back/app/process/native_runs.py`, `back/app/process/native_sharing.py`, `back/app/process/process_service.py`, `back/app/process/resource_facade.py`, `back/app/process/resource_previews.py`, `back/app/process/router.py`, `back/app/process/run_resources.py`, `back/app/process/wait_events.py` |
| `app.process` | `app.console` | `back/app/process/native_engine.py`, `back/app/process/process_service.py`, `back/app/process/router.py` |
| `app.process` | `app.dataset` | `back/app/process/values.py` |
| `app.process` | `app.document` | `back/app/process/definition_migration.py`, `back/app/process/facade.py`, `back/app/process/run_data.py`, `back/app/process/run_resources.py` |
| `app.process` | `app.file_share` | `back/app/process/facade.py`, `back/app/process/input_provenance.py`, `back/app/process/native_engine.py`, `back/app/process/native_router.py`, `back/app/process/process_service.py`, `back/app/process/router.py`, `back/app/process/run_data.py`, `back/app/process/run_resources.py`, `back/app/process/values.py` |
| `app.process` | `app.llm` | `back/app/process/__init__.py`, `back/app/process/agent_capabilities.py`, `back/app/process/bpmn.py`, `back/app/process/dbadmin.py`, `back/app/process/llm_decisions.py`, `back/app/process/native_router.py`, `back/app/process/native_runs.py`, `back/app/process/process_service.py` |
| `app.process` | `app.memory` | `back/app/process/events.py`, `back/app/process/native_actors.py`, `back/app/process/native_router.py`, `back/app/process/native_runs.py`, `back/app/process/router.py` |
| `app.process` | `app.services` | `back/app/process/__init__.py`, `back/app/process/activity_jobs.py`, `back/app/process/bpmn.py`, `back/app/process/catalogue.py`, `back/app/process/code_broker.py`, `back/app/process/dbadmin.py`, `back/app/process/facade.py`, `back/app/process/input_preparation.py`, `back/app/process/mcp.py`, `back/app/process/native_access.py`, `back/app/process/native_definitions.py`, `back/app/process/native_engine.py`, `back/app/process/native_runs.py`, `back/app/process/process_service.py`, `back/app/process/resource_facade.py`, `back/app/process/run_resources.py` |
| `app.process` | `app.share` | `back/app/process/definition_migration.py`, `back/app/process/models.py`, `back/app/process/native_access.py`, `back/app/process/native_router.py`, `back/app/process/native_sharing.py` |
| `app.process` | `app.task` | `back/app/process/activity_controls.py`, `back/app/process/activity_jobs.py`, `back/app/process/code_broker.py`, `back/app/process/document_analysis_migration.py`, `back/app/process/native_engine.py`, `back/app/process/process_service.py`, `back/app/process/retention.py`, `back/app/process/run_observation.py`, `back/app/process/run_resources.py`, `back/app/process/technical_retirement.py` |
| `app.process` | `core.authorize` | `back/app/process/dataset_usage.py`, `back/app/process/facade.py`, `back/app/process/native_access.py`, `back/app/process/native_router.py`, `back/app/process/native_sharing.py`, `back/app/process/router.py` |
| `app.process` | `core.database` | `back/app/process/activity_controls.py`, `back/app/process/activity_jobs.py`, `back/app/process/catalogue.py`, `back/app/process/code_broker.py`, `back/app/process/dataset_usage.py`, `back/app/process/definition_migration.py`, `back/app/process/document_analysis_migration.py`, `back/app/process/events.py`, `back/app/process/export.py`, `back/app/process/facade.py`, `back/app/process/human_requests.py`, `back/app/process/input_editing.py`, `back/app/process/input_preparation.py`, `back/app/process/input_provenance.py`, `back/app/process/interface.py`, `back/app/process/llm_decisions.py`, `back/app/process/message_dispatch.py`, `back/app/process/models.py`, `back/app/process/native_actors.py`, `back/app/process/native_compensation.py`, `back/app/process/native_definitions.py`, `back/app/process/native_engine.py`, `back/app/process/native_runs.py`, `back/app/process/native_sharing.py`, `back/app/process/parallel_starts.py`, `back/app/process/process_service.py`, `back/app/process/progress.py`, `back/app/process/query_policy.py`, `back/app/process/replacement.py`, `back/app/process/resource_facade.py`, `back/app/process/resource_previews.py`, `back/app/process/retention.py`, `back/app/process/retry_planning.py`, `back/app/process/run_data.py`, `back/app/process/run_observation.py`, `back/app/process/run_resources.py`, `back/app/process/signal_dispatch.py`, `back/app/process/technical_retirement.py`, `back/app/process/wait_events.py`, `back/app/process/workers.py` |
| `app.process` | `core.dbadmin` | `back/app/process/dbadmin.py`, `back/app/process/definition_migration.py`, `back/app/process/document_format_migration.py` |
| `app.process` | `core.i18n` | `back/app/process/activity_controls.py`, `back/app/process/fake_engine.py`, `back/app/process/mcp.py`, `back/app/process/process_service.py`, `back/app/process/registry.py`, `back/app/process/router.py` |
| `app.process` | `core.native_runtime` | `back/app/process/bpmn_convergence.py`, `back/app/process/definition_migration.py`, `back/app/process/document_analysis_migration.py`, `back/app/process/technical_retirement.py` |
| `app.process` | `core.params` | `back/app/process/__init__.py`, `back/app/process/input_editing.py`, `back/app/process/process_service.py`, `back/app/process/retention.py`, `back/app/process/router.py`, `back/app/process/run_data.py`, `back/app/process/workers.py` |
| `app.process` | `core.scheduling` | `back/app/process/__init__.py` |
| `app.process` | `core.settings` | `back/app/process/remote_python.py` |
| `app.process` | `core.storage` | `back/app/process/native_router.py`, `back/app/process/process_service.py`, `back/app/process/run_data.py`, `back/app/process/run_resources.py` |
| `app.process` | `core.user` | `back/app/process/activity_controls.py`, `back/app/process/dataset_usage.py`, `back/app/process/events.py`, `back/app/process/facade.py`, `back/app/process/input_preparation.py`, `back/app/process/native_access.py`, `back/app/process/native_actors.py`, `back/app/process/native_definitions.py`, `back/app/process/process_service.py`, `back/app/process/run_observation.py` |
| `app.process` | `core.util` | `back/app/process/bpmn.py`, `back/app/process/input_editing.py`, `back/app/process/native_router.py`, `back/app/process/process_service.py`, `back/app/process/run_data.py`, `back/app/process/run_resources.py` |
| `app.services` | `app.agent` | `back/app/services/admin_service.py`, `back/app/services/agent_registry.py`, `back/app/services/authorization.py`, `back/app/services/authorization_notifications.py`, `back/app/services/authorization_presentation.py`, `back/app/services/authorization_router.py`, `back/app/services/builtin_merge.py`, `back/app/services/catalog.py`, `back/app/services/catalog_refresh_service.py`, `back/app/services/connection_functions.py`, `back/app/services/conversation_catalog.py`, `back/app/services/dbadmin.py`, `back/app/services/facade.py`, `back/app/services/management_scope.py`, `back/app/services/mcp_loader.py`, `back/app/services/permission_catalog.py`, `back/app/services/resource_effects.py`, `back/app/services/router.py`, `back/app/services/runtime_authorization.py`, `back/app/services/runtime_permissions.py`, `back/app/services/skill_generation.py` |
| `app.services` | `app.connection` | `back/app/services/admin_access.py`, `back/app/services/admin_candidates.py`, `back/app/services/admin_contracts.py`, `back/app/services/admin_service.py`, `back/app/services/agent_registry.py`, `back/app/services/authorization.py`, `back/app/services/builtin_merge.py`, `back/app/services/connection_diagnostics.py`, `back/app/services/connection_functions.py`, `back/app/services/conversation_catalog.py`, `back/app/services/dbadmin.py`, `back/app/services/documentation_service.py`, `back/app/services/facade.py`, `back/app/services/management_scope.py`, `back/app/services/mandatory_services.py`, `back/app/services/mcp_authorization.py`, `back/app/services/mcp_client.py`, `back/app/services/mcp_loader.py`, `back/app/services/permission_catalog.py`, `back/app/services/protocols.py`, `back/app/services/rest.py`, `back/app/services/router.py`, `back/app/services/service.py`, `back/app/services/tool_inventory.py` |
| `app.services` | `app.console` | `back/app/services/mcp_loader.py` |
| `app.services` | `app.documentation` | `back/app/services/documentation_service.py` |
| `app.services` | `app.file_share` | `back/app/services/authorization_presentation.py`, `back/app/services/capabilities.py`, `back/app/services/facade.py`, `back/app/services/parameter_definitions.py`, `back/app/services/resource_effects.py`, `back/app/services/rest_uploads.py`, `back/app/services/router.py`, `back/app/services/service.py` |
| `app.services` | `app.llm` | `back/app/services/documentation_service.py`, `back/app/services/mcp_loader.py`, `back/app/services/tool_search_service.py` |
| `app.services` | `app.messenger` | `back/app/services/authorization_notifications.py`, `back/app/services/capabilities.py`, `back/app/services/mcp_loader.py`, `back/app/services/service.py` |
| `app.services` | `app.task` | `back/app/services/facade.py`, `back/app/services/mcp_loader.py`, `back/app/services/resource_effects.py` |
| `app.services` | `app.util` | `back/app/services/search_tool.py` |
| `app.services` | `core.authorize` | `back/app/services/assertions.py`, `back/app/services/authorization.py`, `back/app/services/authorization_notifications.py`, `back/app/services/authorization_router.py`, `back/app/services/conversation_catalog.py`, `back/app/services/desktop_relay_router.py`, `back/app/services/router.py`, `back/app/services/runtime_authorization_router.py` |
| `app.services` | `core.database` | `back/app/services/admin_service.py`, `back/app/services/administration_lock.py`, `back/app/services/authorization.py`, `back/app/services/authorization_models.py`, `back/app/services/authorization_notifications.py`, `back/app/services/authorization_presentation.py`, `back/app/services/authorization_router.py`, `back/app/services/authorization_views.py`, `back/app/services/catalog_refresh_service.py`, `back/app/services/conversation_catalog.py`, `back/app/services/deletion.py`, `back/app/services/desktop_relay.py`, `back/app/services/desktop_relay_models.py`, `back/app/services/documentation_service.py`, `back/app/services/external_authorization.py`, `back/app/services/facade.py`, `back/app/services/mandatory_services.py`, `back/app/services/mcp_loader.py`, `back/app/services/models.py`, `back/app/services/native_authorization_storage.py`, `back/app/services/native_task_effect_evidence.py`, `back/app/services/resource_effects.py`, `back/app/services/runtime_authorization.py`, `back/app/services/runtime_authorization_router.py`, `back/app/services/runtime_permissions.py`, `back/app/services/service.py`, `back/app/services/task_mcp_receipts.py`, `back/app/services/tool_inventory.py`, `back/app/services/tool_search_service.py` |
| `app.services` | `core.dbadmin` | `back/app/services/dbadmin.py`, `back/app/services/mandatory_services.py`, `back/app/services/naming_migration.py` |
| `app.services` | `core.failure_journal` | `back/app/services/mcp_loader.py` |
| `app.services` | `core.i18n` | `back/app/services/agent_registry.py`, `back/app/services/authorization_notifications.py`, `back/app/services/authorization_presentation.py`, `back/app/services/authorization_router.py`, `back/app/services/connection_diagnostics.py`, `back/app/services/connection_functions.py`, `back/app/services/mcp.py`, `back/app/services/mcp_client.py`, `back/app/services/mcp_diagnostics.py`, `back/app/services/mcp_loader.py`, `back/app/services/router.py`, `back/app/services/search_tool.py`, `back/app/services/service.py`, `back/app/services/skill_generation.py`, `back/app/services/tool_errors.py` |
| `app.services` | `core.native_http` | `back/app/services/native_mcp_http.py` |
| `app.services` | `core.native_runtime` | `back/app/services/dbadmin.py`, `back/app/services/mcp_loader.py`, `back/app/services/naming_migration.py`, `back/app/services/native_authorization_storage.py`, `back/app/services/native_mcp_http.py`, `back/app/services/native_mcp_stdio.py`, `back/app/services/native_task_effect_evidence.py`, `back/app/services/service_catalog.py` |
| `app.services` | `core.params` | `back/app/services/builtin_merge.py`, `back/app/services/builtin_seed.py`, `back/app/services/mandatory_services.py`, `back/app/services/mcp_loader.py` |
| `app.services` | `core.settings` | `back/app/services/router.py` |
| `app.services` | `core.user` | `back/app/services/authorization.py`, `back/app/services/authorization_notifications.py`, `back/app/services/authorization_presentation.py`, `back/app/services/authorization_router.py`, `back/app/services/conversation_catalog.py`, `back/app/services/desktop_relay_router.py`, `back/app/services/router.py`, `back/app/services/skill_generation.py` |
| `app.services` | `core.util` | `back/app/services/admin_candidates.py`, `back/app/services/admin_service.py`, `back/app/services/agent_registry.py`, `back/app/services/assertions.py`, `back/app/services/authorization.py`, `back/app/services/authorization_notifications.py`, `back/app/services/authorization_presentation.py`, `back/app/services/authorization_router.py`, `back/app/services/catalog.py`, `back/app/services/desktop_relay.py`, `back/app/services/mcp_authentication.py`, `back/app/services/native_authorization_storage.py`, `back/app/services/rest_uploads.py`, `back/app/services/runtime_authorization.py`, `back/app/services/secrets.py`, `back/app/services/service.py`, `back/app/services/task_mcp_receipts.py` |
| `app.share` | `core.database` | `back/app/share/models.py`, `back/app/share/service.py` |
| `app.share` | `core.dbadmin` | `back/app/share/dbadmin.py` |
| `app.skill` | `app.agent` | `back/app/skill/dbadmin.py`, `back/app/skill/interface.py`, `back/app/skill/learning_service.py`, `back/app/skill/models.py`, `back/app/skill/native_catalogue.py`, `back/app/skill/ownership_recovery.py`, `back/app/skill/personal_catalogue.py`, `back/app/skill/router.py`, `back/app/skill/skill_service.py` |
| `app.skill` | `app.connection` | `back/app/skill/dbadmin.py` |
| `app.skill` | `app.services` | `back/app/skill/dbadmin.py`, `back/app/skill/interface.py`, `back/app/skill/mcp.py`, `back/app/skill/skill_service.py` |
| `app.skill` | `core.authorize` | `back/app/skill/router.py` |
| `app.skill` | `core.database` | `back/app/skill/interface.py`, `back/app/skill/learning_policy.py`, `back/app/skill/learning_service.py`, `back/app/skill/learning_upgrade.py`, `back/app/skill/models.py`, `back/app/skill/personal_catalogue.py`, `back/app/skill/router.py`, `back/app/skill/skill_service.py` |
| `app.skill` | `core.dbadmin` | `back/app/skill/dbadmin.py`, `back/app/skill/learning_upgrade.py`, `back/app/skill/skill_service.py` |
| `app.skill` | `core.native_runtime` | `back/app/skill/dbadmin.py`, `back/app/skill/learning_upgrade.py` |
| `app.skill` | `core.params` | `back/app/skill/dbadmin.py`, `back/app/skill/learning_policy.py`, `back/app/skill/native_catalogue.py` |
| `app.skill` | `core.user` | `back/app/skill/interface.py`, `back/app/skill/router.py` |
| `app.skill` | `core.util` | `back/app/skill/interface.py`, `back/app/skill/learning_service.py`, `back/app/skill/ownership_recovery.py`, `back/app/skill/projection.py`, `back/app/skill/skill_service.py` |
| `app.task` | `app.agent` | `back/app/task/__init__.py`, `back/app/task/activity_snapshot.py`, `back/app/task/agent_adapter.py`, `back/app/task/amendment_service.py`, `back/app/task/budget.py`, `back/app/task/call_recovery.py`, `back/app/task/checkpoint_storage.py`, `back/app/task/collab.py`, `back/app/task/execution_scope.py`, `back/app/task/facade.py`, `back/app/task/live_checkpoint.py`, `back/app/task/mcp.py`, `back/app/task/models.py`, `back/app/task/native_live.py`, `back/app/task/native_outcome.py`, `back/app/task/native_run_storage.py`, `back/app/task/native_scheduler.py`, `back/app/task/native_tree.py`, `back/app/task/operational_state.py`, `back/app/task/outcome.py`, `back/app/task/replacement.py`, `back/app/task/router.py`, `back/app/task/run_events.py`, `back/app/task/runner.py`, `back/app/task/scheduler.py`, `back/app/task/schemas.py`, `back/app/task/task_service.py`, `back/app/task/work_tracking.py`, `back/app/task/working_set.py` |
| `app.task` | `app.goal` | `back/app/task/models.py`, `back/app/task/router.py`, `back/app/task/task_service.py` |
| `app.task` | `app.llm` | `back/app/task/activity_snapshot.py`, `back/app/task/budget.py`, `back/app/task/cost_report.py`, `back/app/task/mcp.py`, `back/app/task/native_scheduler.py`, `back/app/task/scheduler.py`, `back/app/task/startup_timing.py`, `back/app/task/task_service.py` |
| `app.task` | `app.messenger` | `back/app/task/collab.py`, `back/app/task/facade.py`, `back/app/task/scheduler.py`, `back/app/task/task_service.py` |
| `app.task` | `app.services` | `back/app/task/access.py`, `back/app/task/agent_adapter.py`, `back/app/task/collab.py`, `back/app/task/file_links.py`, `back/app/task/mcp.py`, `back/app/task/work_tracking.py` |
| `app.task` | `core.authorize` | `back/app/task/privileges.py`, `back/app/task/router.py`, `back/app/task/run_events.py` |
| `app.task` | `core.database` | `back/app/task/active_lease.py`, `back/app/task/activity.py`, `back/app/task/activity_snapshot.py`, `back/app/task/agent_adapter.py`, `back/app/task/amendment_service.py`, `back/app/task/call_recovery.py`, `back/app/task/checkpoint_storage.py`, `back/app/task/collab.py`, `back/app/task/conversation.py`, `back/app/task/cost_report.py`, `back/app/task/execution_scope.py`, `back/app/task/facade.py`, `back/app/task/file_links.py`, `back/app/task/html_migration.py`, `back/app/task/input_requests.py`, `back/app/task/live_checkpoint.py`, `back/app/task/mcp.py`, `back/app/task/models.py`, `back/app/task/native_live.py`, `back/app/task/native_outcome.py`, `back/app/task/native_plan.py`, `back/app/task/native_run_storage.py`, `back/app/task/native_scheduler.py`, `back/app/task/native_tree.py`, `back/app/task/outcome.py`, `back/app/task/progress.py`, `back/app/task/replacement.py`, `back/app/task/replacement_tree.py`, `back/app/task/resource_facade.py`, `back/app/task/router.py`, `back/app/task/run_events.py`, `back/app/task/scheduler.py`, `back/app/task/startup_timing.py`, `back/app/task/task_service.py`, `back/app/task/work_projection.py`, `back/app/task/work_tracking.py`, `back/app/task/working_set.py` |
| `app.task` | `core.dbadmin` | `back/app/task/dbadmin.py`, `back/app/task/html_migration.py` |
| `app.task` | `core.i18n` | `back/app/task/budget.py`, `back/app/task/call_recovery.py`, `back/app/task/collab.py`, `back/app/task/facade.py`, `back/app/task/mcp.py`, `back/app/task/native_tree.py`, `back/app/task/router.py`, `back/app/task/scheduler.py`, `back/app/task/task_service.py` |
| `app.task` | `core.native_runtime` | `back/app/task/html_migration.py`, `back/app/task/native_live.py`, `back/app/task/native_outcome.py`, `back/app/task/native_plan.py`, `back/app/task/native_run_storage.py`, `back/app/task/native_scheduler.py`, `back/app/task/native_tree.py` |
| `app.task` | `core.params` | `back/app/task/budget.py`, `back/app/task/collab.py`, `back/app/task/mcp.py`, `back/app/task/native_outcome.py`, `back/app/task/native_scheduler.py`, `back/app/task/scheduler.py`, `back/app/task/settings_service.py` |
| `app.task` | `core.settings` | `back/app/task/html_migration.py` |
| `app.task` | `core.user` | `back/app/task/html_migration.py`, `back/app/task/mcp.py`, `back/app/task/native_outcome.py`, `back/app/task/native_plan.py`, `back/app/task/native_run_storage.py`, `back/app/task/native_scheduler.py`, `back/app/task/native_tree.py`, `back/app/task/run_events.py`, `back/app/task/task_service.py` |
| `app.task` | `core.util` | `back/app/task/activity_snapshot.py`, `back/app/task/facade.py`, `back/app/task/html_migration.py`, `back/app/task/mcp.py`, `back/app/task/models.py`, `back/app/task/native_outcome.py`, `back/app/task/native_run_storage.py`, `back/app/task/operational_state.py`, `back/app/task/router.py`, `back/app/task/schemas.py` |
| `app.topic` | `app.agent` | `back/app/topic/evaluation.py`, `back/app/topic/router.py`, `back/app/topic/sequential_detection.py`, `back/app/topic/service.py` |
| `app.topic` | `app.connection` | `back/app/topic/resource_facade.py`, `back/app/topic/router.py`, `back/app/topic/service.py` |
| `app.topic` | `app.conversation` | `back/app/topic/service.py` |
| `app.topic` | `app.dataset` | `back/app/topic/router.py`, `back/app/topic/service.py` |
| `app.topic` | `app.document` | `back/app/topic/router.py`, `back/app/topic/service.py` |
| `app.topic` | `app.llm` | `back/app/topic/classifier.py`, `back/app/topic/evaluation.py`, `back/app/topic/runtime_detection.py`, `back/app/topic/sequential_detection.py`, `back/app/topic/service.py` |
| `app.topic` | `app.memory` | `back/app/topic/router.py`, `back/app/topic/service.py` |
| `app.topic` | `app.messenger` | `back/app/topic/service.py` |
| `app.topic` | `app.process` | `back/app/topic/service.py` |
| `app.topic` | `app.services` | `back/app/topic/mcp.py` |
| `app.topic` | `app.task` | `back/app/topic/service.py` |
| `app.topic` | `core.authorize` | `back/app/topic/privileges.py`, `back/app/topic/router.py` |
| `app.topic` | `core.database` | `back/app/topic/models.py`, `back/app/topic/resource_facade.py`, `back/app/topic/resource_index.py`, `back/app/topic/router.py`, `back/app/topic/runtime_detection.py`, `back/app/topic/service.py` |
| `app.topic` | `core.i18n` | `back/app/topic/classifier.py`, `back/app/topic/service.py` |
| `app.topic` | `core.params` | `back/app/topic/classifier.py`, `back/app/topic/sequential_detection.py` |
| `app.topic` | `core.user` | `back/app/topic/router.py` |
| `app.topic` | `core.util` | `back/app/topic/service.py` |
| `app.util` | `core.params` | `back/app/util/search.py` |
| `app.voice` | `app.agent` | `back/app/voice/conversation_service.py`, `back/app/voice/engine.py`, `back/app/voice/events.py`, `back/app/voice/facade.py`, `back/app/voice/inspection_service.py`, `back/app/voice/mcp.py`, `back/app/voice/monitoring_service.py`, `back/app/voice/realtime_engine.py`, `back/app/voice/realtime_tools.py`, `back/app/voice/router.py` |
| `app.voice` | `app.connection` | `back/app/voice/conversation_service.py`, `back/app/voice/events.py`, `back/app/voice/facade.py`, `back/app/voice/mcp.py`, `back/app/voice/monitoring_service.py` |
| `app.voice` | `app.conversation` | `back/app/voice/conversation_service.py`, `back/app/voice/engine.py`, `back/app/voice/inspection_service.py`, `back/app/voice/management_service.py`, `back/app/voice/mcp.py`, `back/app/voice/monitoring_service.py`, `back/app/voice/realtime_engine.py`, `back/app/voice/realtime_tools.py` |
| `app.voice` | `app.llm` | `back/app/voice/engine.py`, `back/app/voice/facade.py`, `back/app/voice/inspection_service.py`, `back/app/voice/management_service.py`, `back/app/voice/monitoring_service.py`, `back/app/voice/realtime_engine.py`, `back/app/voice/realtime_tools.py` |
| `app.voice` | `app.memory` | `back/app/voice/realtime_tools.py`, `back/app/voice/session.py` |
| `app.voice` | `app.messenger` | `back/app/voice/conversation_service.py`, `back/app/voice/events.py`, `back/app/voice/facade.py`, `back/app/voice/mcp.py`, `back/app/voice/monitoring_service.py`, `back/app/voice/session.py` |
| `app.voice` | `app.process` | `back/app/voice/realtime_tools.py` |
| `app.voice` | `app.services` | `back/app/voice/conversation_service.py`, `back/app/voice/facade.py`, `back/app/voice/management_service.py`, `back/app/voice/mcp.py`, `back/app/voice/monitoring_service.py`, `back/app/voice/realtime_tools.py` |
| `app.voice` | `app.task` | `back/app/voice/mcp.py` |
| `app.voice` | `core.authorize` | `back/app/voice/router.py` |
| `app.voice` | `core.database` | `back/app/voice/conversation_service.py`, `back/app/voice/engine.py`, `back/app/voice/events.py`, `back/app/voice/facade.py`, `back/app/voice/inspection_service.py`, `back/app/voice/management_service.py`, `back/app/voice/models.py`, `back/app/voice/monitoring_service.py`, `back/app/voice/realtime_engine.py`, `back/app/voice/realtime_tools.py`, `back/app/voice/runtime_control.py`, `back/app/voice/session.py` |
| `app.voice` | `core.i18n` | `back/app/voice/call_manager.py`, `back/app/voice/engine.py`, `back/app/voice/mcp.py`, `back/app/voice/realtime_engine.py`, `back/app/voice/relay.py`, `back/app/voice/router.py` |
| `app.voice` | `core.params` | `back/app/voice/__init__.py`, `back/app/voice/audio_devices.py`, `back/app/voice/mcp.py` |
| `app.voice` | `core.scheduling` | `back/app/voice/__init__.py` |
| `app.voice` | `core.user` | `back/app/voice/events.py` |
| `app.voice` | `core.util` | `back/app/voice/audio.py`, `back/app/voice/conversation_service.py` |
| `app.webhook` | `app.agent` | `back/app/webhook/functions.py` |
| `app.webhook` | `app.connection` | `back/app/webhook/functions.py` |
| `app.webhook` | `app.services` | `back/app/webhook/functions.py` |
| `app.webhook` | `app.task` | `back/app/webhook/functions.py` |
| `app.webhook` | `core.database` | `back/app/webhook/functions.py` |
| `app.webhook` | `core.i18n` | `back/app/webhook/functions.py` |
| `bridge.affine` | `core.i18n` | `back/bridge/affine/client.py` |
| `bridge.affine` | `core.util` | `back/bridge/affine/client.py` |
| `bridge.anthropic` | `app.llm` | `back/bridge/anthropic/__init__.py`, `back/bridge/anthropic/parameters.py`, `back/bridge/anthropic/resources.py` |
| `bridge.azure_speech` | `app.llm` | `back/bridge/azure_speech/__init__.py`, `back/bridge/azure_speech/resources.py`, `back/bridge/azure_speech/speech.py` |
| `bridge.azure_speech` | `core.util` | `back/bridge/azure_speech/resources.py`, `back/bridge/azure_speech/speech.py` |
| `bridge.byteplus` | `app.llm` | `back/bridge/byteplus/__init__.py`, `back/bridge/byteplus/media.py` |
| `bridge.byteplus` | `core.util` | `back/bridge/byteplus/media.py` |
| `bridge.calendar` | `app.calendar` | `back/bridge/calendar/__init__.py`, `back/bridge/calendar/caldav.py`, `back/bridge/calendar/providers.py`, `back/bridge/calendar/rest.py`, `back/bridge/calendar/transport.py` |
| `bridge.calendar` | `app.file_share` | `back/bridge/calendar/transport.py` |
| `bridge.cerebras` | `app.llm` | `back/bridge/cerebras/__init__.py` |
| `bridge.claude_agent` | `app.agent` | `back/bridge/claude_agent/harness_provider.py` |
| `bridge.claude_agent` | `app.harnesses` | `back/bridge/claude_agent/harness_provider.py` |
| `bridge.claude_agent` | `app.mcp` | `back/bridge/claude_agent/harness_provider.py` |
| `bridge.claude_agent` | `bridge.harness` | `back/bridge/claude_agent/harness_provider.py` |
| `bridge.claude_agent` | `core.params` | `back/bridge/claude_agent/harness_provider.py` |
| `bridge.code_server` | `app.agent` | `back/bridge/code_server/adapter.py` |
| `bridge.code_server` | `app.code` | `back/bridge/code_server/__init__.py`, `back/bridge/code_server/adapter.py`, `back/bridge/code_server/deployment.py` |
| `bridge.code_server` | `app.console` | `back/bridge/code_server/__init__.py`, `back/bridge/code_server/adapter.py`, `back/bridge/code_server/deployment.py` |
| `bridge.code_server` | `app.file_share` | `back/bridge/code_server/__init__.py` |
| `bridge.code_server` | `core.database` | `back/bridge/code_server/adapter.py`, `back/bridge/code_server/deployment.py` |
| `bridge.codex` | `app.agent` | `back/bridge/codex/harness_provider.py`, `back/bridge/codex/runtime_credentials.py` |
| `bridge.codex` | `app.harnesses` | `back/bridge/codex/harness_provider.py`, `back/bridge/codex/runtime_credentials.py` |
| `bridge.codex` | `app.llm` | `back/bridge/codex/runtime_credentials.py` |
| `bridge.codex` | `app.mcp` | `back/bridge/codex/harness_provider.py`, `back/bridge/codex/runtime_credentials.py` |
| `bridge.codex` | `app.skill` | `back/bridge/codex/harness_provider.py` |
| `bridge.codex` | `bridge.harness` | `back/bridge/codex/harness_provider.py` |
| `bridge.codex` | `core.authorize` | `back/bridge/codex/router.py` |
| `bridge.codex` | `core.params` | `back/bridge/codex/harness_provider.py` |
| `bridge.cohere` | `app.llm` | `back/bridge/cohere/__init__.py` |
| `bridge.deepseek` | `app.llm` | `back/bridge/deepseek/__init__.py`, `back/bridge/deepseek/parameters.py`, `back/bridge/deepseek/quota.py` |
| `bridge.deepseek` | `core.util` | `back/bridge/deepseek/quota.py` |
| `bridge.deepseek_harness` | `app.agent` | `back/bridge/deepseek_harness/harness_provider.py` |
| `bridge.deepseek_harness` | `app.harnesses` | `back/bridge/deepseek_harness/harness_provider.py`, `back/bridge/deepseek_harness/runtime_adapter.py` |
| `bridge.deepseek_harness` | `app.llm` | `back/bridge/deepseek_harness/harness_provider.py` |
| `bridge.deepseek_harness` | `app.mcp` | `back/bridge/deepseek_harness/harness_provider.py` |
| `bridge.deepseek_harness` | `app.skill` | `back/bridge/deepseek_harness/harness_provider.py` |
| `bridge.deepseek_harness` | `bridge.harness` | `back/bridge/deepseek_harness/harness_provider.py` |
| `bridge.deepseek_harness` | `core.params` | `back/bridge/deepseek_harness/harness_provider.py` |
| `bridge.elevenlabs` | `app.llm` | `back/bridge/elevenlabs/__init__.py`, `back/bridge/elevenlabs/multimedia.py`, `back/bridge/elevenlabs/quota.py`, `back/bridge/elevenlabs/resources.py`, `back/bridge/elevenlabs/speech.py`, `back/bridge/elevenlabs/transcription.py` |
| `bridge.elevenlabs` | `core.util` | `back/bridge/elevenlabs/resources.py`, `back/bridge/elevenlabs/speech.py`, `back/bridge/elevenlabs/transcription.py` |
| `bridge.fireworks` | `app.llm` | `back/bridge/fireworks/__init__.py`, `back/bridge/fireworks/image.py` |
| `bridge.google` | `app.llm` | `back/bridge/google/__init__.py`, `back/bridge/google/image.py`, `back/bridge/google/parameters.py`, `back/bridge/google/resources.py`, `back/bridge/google/speech.py` |
| `bridge.google` | `core.util` | `back/bridge/google/image.py`, `back/bridge/google/resources.py`, `back/bridge/google/speech.py` |
| `bridge.groq` | `app.llm` | `back/bridge/groq/__init__.py`, `back/bridge/groq/parameters.py` |
| `bridge.harness` | `core.authorize` | `back/bridge/harness/router.py` |
| `bridge.harness` | `core.i18n` | `back/bridge/harness/manager.py` |
| `bridge.harness` | `core.params` | `back/bridge/harness/compose.py`, `back/bridge/harness/configuration.py`, `back/bridge/harness/diagnostics.py`, `back/bridge/harness/manager.py`, `back/bridge/harness/router.py` |
| `bridge.harness` | `core.settings` | `back/bridge/harness/diagnostics.py`, `back/bridge/harness/distribution.py` |
| `bridge.harness` | `core.util` | `back/bridge/harness/compose.py`, `back/bridge/harness/diagnostics.py`, `back/bridge/harness/manager.py` |
| `bridge.hermes` | `app.agent` | `back/bridge/hermes/agent_driver.py`, `back/bridge/hermes/checkpoint_policy.py`, `back/bridge/hermes/driver.py`, `back/bridge/hermes/executor.py`, `back/bridge/hermes/harness_provider.py`, `back/bridge/hermes/harness_supervisor.py`, `back/bridge/hermes/kanban.py`, `back/bridge/hermes/manager.py`, `back/bridge/hermes/media.py`, `back/bridge/hermes/prompt.py`, `back/bridge/hermes/router.py`, `back/bridge/hermes/session_binding.py`, `back/bridge/hermes/skill_sync.py` |
| `bridge.hermes` | `app.connection` | `back/bridge/hermes/manager.py` |
| `bridge.hermes` | `app.file_share` | `back/bridge/hermes/paths.py` |
| `bridge.hermes` | `app.harnesses` | `back/bridge/hermes/harness_provider.py`, `back/bridge/hermes/manager.py` |
| `bridge.hermes` | `app.llm` | `back/bridge/hermes/executor.py`, `back/bridge/hermes/kanban.py`, `back/bridge/hermes/manager.py`, `back/bridge/hermes/media.py` |
| `bridge.hermes` | `app.mcp` | `back/bridge/hermes/manager.py`, `back/bridge/hermes/router.py` |
| `bridge.hermes` | `app.memory` | `back/bridge/hermes/router.py`, `back/bridge/hermes/schemas.py` |
| `bridge.hermes` | `app.messenger` | `back/bridge/hermes/approvals.py`, `back/bridge/hermes/executor.py`, `back/bridge/hermes/media.py` |
| `bridge.hermes` | `app.process` | `back/bridge/hermes/prompt.py` |
| `bridge.hermes` | `app.services` | `back/bridge/hermes/agent_driver.py`, `back/bridge/hermes/executor.py`, `back/bridge/hermes/manager.py`, `back/bridge/hermes/prompt.py` |
| `bridge.hermes` | `app.skill` | `back/bridge/hermes/prompt.py`, `back/bridge/hermes/skill_sync.py` |
| `bridge.hermes` | `bridge.harness` | `back/bridge/hermes/manager.py` |
| `bridge.hermes` | `core.authorize` | `back/bridge/hermes/router.py` |
| `bridge.hermes` | `core.database` | `back/bridge/hermes/agent_driver.py`, `back/bridge/hermes/config_service.py`, `back/bridge/hermes/manager.py`, `back/bridge/hermes/media.py`, `back/bridge/hermes/models.py`, `back/bridge/hermes/session_binding.py`, `back/bridge/hermes/skill_sync.py` |
| `bridge.hermes` | `core.dbadmin` | `back/bridge/hermes/dbadmin.py` |
| `bridge.hermes` | `core.i18n` | `back/bridge/hermes/client.py`, `back/bridge/hermes/config_service.py`, `back/bridge/hermes/executor.py`, `back/bridge/hermes/kanban.py`, `back/bridge/hermes/manager.py`, `back/bridge/hermes/router.py` |
| `bridge.hermes` | `core.params` | `back/bridge/hermes/executor.py`, `back/bridge/hermes/harness_provider.py`, `back/bridge/hermes/manager.py` |
| `bridge.hermes` | `core.util` | `back/bridge/hermes/client.py`, `back/bridge/hermes/config_service.py`, `back/bridge/hermes/driver.py`, `back/bridge/hermes/executor.py`, `back/bridge/hermes/harness_provider.py`, `back/bridge/hermes/kanban.py`, `back/bridge/hermes/manager.py`, `back/bridge/hermes/session_binding.py` |
| `bridge.huggingface` | `app.llm` | `back/bridge/huggingface/__init__.py`, `back/bridge/huggingface/inference.py`, `back/bridge/huggingface/resources.py` |
| `bridge.huggingface` | `core.util` | `back/bridge/huggingface/inference.py`, `back/bridge/huggingface/resources.py` |
| `bridge.mail` | `app.agent` | `back/bridge/mail/approvals.py`, `back/bridge/mail/browser_service.py`, `back/bridge/mail/connection_service.py`, `back/bridge/mail/router.py`, `back/bridge/mail/service.py` |
| `bridge.mail` | `app.connection` | `back/bridge/mail/connection_service.py`, `back/bridge/mail/inbound.py`, `back/bridge/mail/messenger.py`, `back/bridge/mail/router.py`, `back/bridge/mail/search_index.py`, `back/bridge/mail/service.py` |
| `bridge.mail` | `app.contact` | `back/bridge/mail/inbound.py` |
| `bridge.mail` | `app.file_share` | `back/bridge/mail/__init__.py`, `back/bridge/mail/file_transport.py`, `back/bridge/mail/search_index.py`, `back/bridge/mail/service.py` |
| `bridge.mail` | `app.messenger` | `back/bridge/mail/__init__.py`, `back/bridge/mail/approvals.py`, `back/bridge/mail/inbound.py`, `back/bridge/mail/messenger.py`, `back/bridge/mail/service.py` |
| `bridge.mail` | `app.services` | `back/bridge/mail/__init__.py`, `back/bridge/mail/browser_service.py`, `back/bridge/mail/connection_service.py`, `back/bridge/mail/contracts.py`, `back/bridge/mail/file_transport.py`, `back/bridge/mail/inbound.py`, `back/bridge/mail/mcp.py`, `back/bridge/mail/router.py`, `back/bridge/mail/search_index.py`, `back/bridge/mail/service.py` |
| `bridge.mail` | `core.authorize` | `back/bridge/mail/approvals.py`, `back/bridge/mail/assertions.py`, `back/bridge/mail/browser_service.py`, `back/bridge/mail/router.py` |
| `bridge.mail` | `core.database` | `back/bridge/mail/approvals.py`, `back/bridge/mail/browser_service.py`, `back/bridge/mail/inbound.py`, `back/bridge/mail/messenger.py`, `back/bridge/mail/models.py`, `back/bridge/mail/native_inbound.py`, `back/bridge/mail/router.py`, `back/bridge/mail/search_index.py`, `back/bridge/mail/service.py` |
| `bridge.mail` | `core.dbadmin` | `back/bridge/mail/dbadmin.py` |
| `bridge.mail` | `core.i18n` | `back/bridge/mail/approvals.py`, `back/bridge/mail/messenger.py` |
| `bridge.mail` | `core.native_runtime` | `back/bridge/mail/native_inbound.py` |
| `bridge.mail` | `core.user` | `back/bridge/mail/approvals.py`, `back/bridge/mail/browser_service.py`, `back/bridge/mail/connection_service.py`, `back/bridge/mail/router.py`, `back/bridge/mail/search_index.py`, `back/bridge/mail/service.py` |
| `bridge.mail` | `core.util` | `back/bridge/mail/browser_service.py`, `back/bridge/mail/file_transport.py`, `back/bridge/mail/service.py` |
| `bridge.mammouth` | `app.llm` | `back/bridge/mammouth/__init__.py`, `back/bridge/mammouth/image.py`, `back/bridge/mammouth/multimedia.py`, `back/bridge/mammouth/protocol.py`, `back/bridge/mammouth/quota.py`, `back/bridge/mammouth/resources.py` |
| `bridge.mammouth` | `core.util` | `back/bridge/mammouth/image.py`, `back/bridge/mammouth/multimedia.py`, `back/bridge/mammouth/quota.py`, `back/bridge/mammouth/resources.py` |
| `bridge.matrix` | `app.agent` | `back/bridge/matrix/voice_listener.py` |
| `bridge.matrix` | `app.connection` | `back/bridge/matrix/client.py`, `back/bridge/matrix/voice_listener.py`, `back/bridge/matrix/voice_provider.py` |
| `bridge.matrix` | `app.messenger` | `back/bridge/matrix/__init__.py`, `back/bridge/matrix/client.py`, `back/bridge/matrix/messenger.py`, `back/bridge/matrix/voice_listener.py`, `back/bridge/matrix/voice_provider.py` |
| `bridge.matrix` | `app.services` | `back/bridge/matrix/voice_provider.py` |
| `bridge.matrix` | `app.voice` | `back/bridge/matrix/__init__.py`, `back/bridge/matrix/call.py`, `back/bridge/matrix/voice_listener.py`, `back/bridge/matrix/voice_provider.py` |
| `bridge.matrix` | `core.database` | `back/bridge/matrix/voice_listener.py` |
| `bridge.matrix` | `core.i18n` | `back/bridge/matrix/client.py`, `back/bridge/matrix/messenger.py` |
| `bridge.matrix` | `core.params` | `back/bridge/matrix/client.py`, `back/bridge/matrix/messenger.py`, `back/bridge/matrix/voice_listener.py` |
| `bridge.matrix` | `core.settings` | `back/bridge/matrix/client.py` |
| `bridge.matrix` | `core.util` | `back/bridge/matrix/call.py`, `back/bridge/matrix/client.py`, `back/bridge/matrix/messenger.py`, `back/bridge/matrix/voice_listener.py` |
| `bridge.mistral` | `app.llm` | `back/bridge/mistral/__init__.py` |
| `bridge.models_dev` | `app.llm` | `back/bridge/models_dev/__init__.py`, `back/bridge/models_dev/service.py` |
| `bridge.models_dev` | `core.util` | `back/bridge/models_dev/service.py` |
| `bridge.n8n` | `app.process` | `back/bridge/n8n/__init__.py`, `back/bridge/n8n/engine.py`, `back/bridge/n8n/errors.py` |
| `bridge.n8n` | `core.authorize` | `back/bridge/n8n/router.py` |
| `bridge.n8n` | `core.i18n` | `back/bridge/n8n/client.py`, `back/bridge/n8n/engine.py` |
| `bridge.n8n` | `core.params` | `back/bridge/n8n/configuration.py`, `back/bridge/n8n/engine.py` |
| `bridge.nextcloud` | `app.agent` | `back/bridge/nextcloud/call_listener.py` |
| `bridge.nextcloud` | `app.connection` | `back/bridge/nextcloud/call_listener.py`, `back/bridge/nextcloud/voice_provider.py` |
| `bridge.nextcloud` | `app.file_share` | `back/bridge/nextcloud/__init__.py`, `back/bridge/nextcloud/file_share.py` |
| `bridge.nextcloud` | `app.messenger` | `back/bridge/nextcloud/__init__.py`, `back/bridge/nextcloud/call_listener.py`, `back/bridge/nextcloud/client.py`, `back/bridge/nextcloud/credentials.py`, `back/bridge/nextcloud/messenger.py`, `back/bridge/nextcloud/voice_provider.py` |
| `bridge.nextcloud` | `app.services` | `back/bridge/nextcloud/voice_provider.py` |
| `bridge.nextcloud` | `app.voice` | `back/bridge/nextcloud/__init__.py`, `back/bridge/nextcloud/call.py`, `back/bridge/nextcloud/call_listener.py`, `back/bridge/nextcloud/voice_provider.py` |
| `bridge.nextcloud` | `core.database` | `back/bridge/nextcloud/call_listener.py` |
| `bridge.nextcloud` | `core.i18n` | `back/bridge/nextcloud/call.py`, `back/bridge/nextcloud/client.py`, `back/bridge/nextcloud/credentials.py`, `back/bridge/nextcloud/file_share.py`, `back/bridge/nextcloud/messenger.py`, `back/bridge/nextcloud/signaling.py`, `back/bridge/nextcloud/voice_provider.py` |
| `bridge.nextcloud` | `core.params` | `back/bridge/nextcloud/call.py`, `back/bridge/nextcloud/call_listener.py`, `back/bridge/nextcloud/messenger.py` |
| `bridge.nextcloud` | `core.util` | `back/bridge/nextcloud/call.py`, `back/bridge/nextcloud/call_listener.py`, `back/bridge/nextcloud/client.py`, `back/bridge/nextcloud/file_share.py`, `back/bridge/nextcloud/messenger.py`, `back/bridge/nextcloud/signaling.py` |
| `bridge.nvidia` | `app.llm` | `back/bridge/nvidia/__init__.py` |
| `bridge.ollama` | `app.llm` | `back/bridge/ollama/__init__.py`, `back/bridge/ollama/services.py` |
| `bridge.ollama` | `core.i18n` | `back/bridge/ollama/services.py` |
| `bridge.ollama` | `core.util` | `back/bridge/ollama/services.py` |
| `bridge.one_bot` | `app.connection` | `back/bridge/one_bot/messenger.py`, `back/bridge/one_bot/router.py` |
| `bridge.one_bot` | `app.messenger` | `back/bridge/one_bot/__init__.py`, `back/bridge/one_bot/client.py`, `back/bridge/one_bot/messenger.py`, `back/bridge/one_bot/router.py` |
| `bridge.one_bot` | `core.database` | `back/bridge/one_bot/router.py` |
| `bridge.one_bot` | `core.i18n` | `back/bridge/one_bot/client.py`, `back/bridge/one_bot/messenger.py` |
| `bridge.one_bot` | `core.util` | `back/bridge/one_bot/client.py`, `back/bridge/one_bot/messenger.py`, `back/bridge/one_bot/router.py` |
| `bridge.openai` | `app.llm` | `back/bridge/openai/__init__.py`, `back/bridge/openai/codex.py`, `back/bridge/openai/codex_models.py`, `back/bridge/openai/codex_oauth.py`, `back/bridge/openai/codex_quota.py`, `back/bridge/openai/image.py`, `back/bridge/openai/parameters.py`, `back/bridge/openai/realtime.py`, `back/bridge/openai/resources.py`, `back/bridge/openai/transcription.py` |
| `bridge.openai` | `core.database` | `back/bridge/openai/codex_oauth.py` |
| `bridge.openai` | `core.i18n` | `back/bridge/openai/codex_oauth.py`, `back/bridge/openai/codex_quota.py` |
| `bridge.openai` | `core.util` | `back/bridge/openai/codex_models.py`, `back/bridge/openai/codex_oauth.py`, `back/bridge/openai/codex_quota.py`, `back/bridge/openai/codex_responses.py`, `back/bridge/openai/image.py`, `back/bridge/openai/realtime.py` |
| `bridge.openrouter` | `app.llm` | `back/bridge/openrouter/__init__.py`, `back/bridge/openrouter/decisions.py`, `back/bridge/openrouter/image.py`, `back/bridge/openrouter/multimedia.py`, `back/bridge/openrouter/quota.py`, `back/bridge/openrouter/resources.py`, `back/bridge/openrouter/transcription.py` |
| `bridge.openrouter` | `core.i18n` | `back/bridge/openrouter/resources.py` |
| `bridge.openrouter` | `core.util` | `back/bridge/openrouter/decisions.py`, `back/bridge/openrouter/image.py`, `back/bridge/openrouter/multimedia.py`, `back/bridge/openrouter/quota.py`, `back/bridge/openrouter/resources.py`, `back/bridge/openrouter/transcription.py`, `back/bridge/openrouter/usage.py` |
| `bridge.perplexity` | `app.llm` | `back/bridge/perplexity/__init__.py` |
| `bridge.samba` | `app.file_share` | `back/bridge/samba/__init__.py`, `back/bridge/samba/file_share.py` |
| `bridge.samba` | `core.util` | `back/bridge/samba/file_share.py` |
| `bridge.sunoapi` | `app.llm` | `back/bridge/sunoapi/__init__.py`, `back/bridge/sunoapi/media.py`, `back/bridge/sunoapi/quota.py` |
| `bridge.sunoapi` | `core.i18n` | `back/bridge/sunoapi/quota.py` |
| `bridge.sunoapi` | `core.util` | `back/bridge/sunoapi/media.py` |
| `bridge.telegram` | `app.messenger` | `back/bridge/telegram/__init__.py`, `back/bridge/telegram/client.py`, `back/bridge/telegram/messenger.py` |
| `bridge.telegram` | `core.params` | `back/bridge/telegram/messenger.py` |
| `bridge.telegram` | `core.util` | `back/bridge/telegram/client.py`, `back/bridge/telegram/messenger.py` |
| `bridge.together` | `app.llm` | `back/bridge/together/__init__.py` |
| `bridge.whatsapp` | `app.connection` | `back/bridge/whatsapp/router.py` |
| `bridge.whatsapp` | `app.messenger` | `back/bridge/whatsapp/__init__.py`, `back/bridge/whatsapp/client.py`, `back/bridge/whatsapp/messenger.py`, `back/bridge/whatsapp/router.py` |
| `bridge.whatsapp` | `app.services` | `back/bridge/whatsapp/router.py` |
| `bridge.whatsapp` | `core.authorize` | `back/bridge/whatsapp/router.py` |
| `bridge.whatsapp` | `core.params` | `back/bridge/whatsapp/messenger.py`, `back/bridge/whatsapp/router.py` |
| `bridge.whatsapp` | `core.util` | `back/bridge/whatsapp/client.py`, `back/bridge/whatsapp/messenger.py`, `back/bridge/whatsapp/router.py` |
| `bridge.xai` | `app.llm` | `back/bridge/xai/__init__.py`, `back/bridge/xai/parameters.py`, `back/bridge/xai/responses.py` |
| `core.api` | `core.authorize` | `back/core/api.py` |
| `core.api` | `core.database` | `back/core/api.py` |
| `core.api` | `core.logging` | `back/core/api.py` |
| `core.api` | `core.observability` | `back/core/api.py` |
| `core.api` | `core.params` | `back/core/api.py` |
| `core.api` | `core.rate_limit` | `back/core/api.py` |
| `core.api` | `core.user` | `back/core/api.py` |
| `core.api` | `core.util` | `back/core/api.py` |
| `core.authorize` | `core.database` | `back/core/authorize/admin_guard.py`, `back/core/authorize/assignment_service.py`, `back/core/authorize/assignment_storage.py`, `back/core/authorize/guard_provider.py`, `back/core/authorize/model_scanner.py`, `back/core/authorize/models.py`, `back/core/authorize/role_privileges.py`, `back/core/authorize/router.py` |
| `core.authorize` | `core.dbadmin` | `back/core/authorize/dbadmin.py` |
| `core.authorize` | `core.i18n` | `back/core/authorize/admin_guard.py`, `back/core/authorize/assignment_service.py`, `back/core/authorize/guard_provider.py`, `back/core/authorize/router.py` |
| `core.authorize` | `core.native_runtime` | `back/core/authorize/admin_guard.py`, `back/core/authorize/assignment_service.py`, `back/core/authorize/assignment_storage.py`, `back/core/authorize/role_privileges.py` |
| `core.authorize` | `core.params` | `back/core/authorize/generate_accessors.py` |
| `core.authorize` | `core.user` | `back/core/authorize/admin_guard.py`, `back/core/authorize/assertions.py`, `back/core/authorize/assignment_service.py`, `back/core/authorize/assignment_storage.py`, `back/core/authorize/authorize_service.py`, `back/core/authorize/guard_provider.py`, `back/core/authorize/logic.py`, `back/core/authorize/models.py`, `back/core/authorize/role_privileges.py`, `back/core/authorize/router.py`, `back/core/authorize/schemas.py` |
| `core.database` | `core.native_runtime` | `back/core/database/native.py`, `back/core/database/native_notifications.py`, `back/core/database/native_transport.py` |
| `core.database` | `core.user` | `back/core/database/history.py` |
| `core.database` | `core.util` | `back/core/database/vector.py` |
| `core.dbadmin` | `core.database` | `back/core/dbadmin/_internal/dataset_merge.py`, `back/core/dbadmin/_internal/native_postgres.py`, `back/core/dbadmin/_internal/orchestration.py`, `back/core/dbadmin/_internal/sync_lock.py`, `back/core/dbadmin/actions.py`, `back/core/dbadmin/models.py`, `back/core/dbadmin/orchestrator.py` |
| `core.dbadmin` | `core.native_runtime` | `back/core/dbadmin/_internal/action_journal.py`, `back/core/dbadmin/_internal/native_postgres.py`, `back/core/dbadmin/_internal/orchestration.py`, `back/core/dbadmin/_internal/sync_lock.py` |
| `core.dbadmin` | `core.update_diagnostics` | `back/core/dbadmin/__main__.py`, `back/core/dbadmin/_internal/atlas.py`, `back/core/dbadmin/_internal/dataset_merge.py`, `back/core/dbadmin/_internal/native_control.py`, `back/core/dbadmin/_internal/orchestration.py`, `back/core/dbadmin/actions.py`, `back/core/dbadmin/orchestrator.py` |
| `core.document` | `core.preview` | `back/core/document/pdf_export.py` |
| `core.document` | `core.util` | `back/core/document/pdf_export.py`, `back/core/document/pdf_page.py` |
| `core.i18n` | `core.params` | `back/core/i18n/i18n_service.py` |
| `core.i18n` | `core.user` | `back/core/i18n/i18n_service.py` |
| `core.logging` | `core.i18n` | `back/core/logging.py` |
| `core.logging` | `core.secrets` | `back/core/logging.py` |
| `core.native_runtime` | `core.util` | `back/core/native_runtime.py` |
| `core.observability` | `core.database` | `back/core/observability.py` |
| `core.observability` | `core.params` | `back/core/observability.py` |
| `core.observability` | `core.util` | `back/core/observability.py` |
| `core.params` | `core.authorize` | `back/core/params/router.py` |
| `core.params` | `core.database` | `back/core/params/internal_secrets.py`, `back/core/params/models.py`, `back/core/params/native_listing.py`, `back/core/params/params_service.py`, `back/core/params/router.py` |
| `core.params` | `core.dbadmin` | `back/core/params/dbadmin.py`, `back/core/params/params_service.py` |
| `core.params` | `core.i18n` | `back/core/params/router.py` |
| `core.params` | `core.native_runtime` | `back/core/params/dbadmin.py`, `back/core/params/native_listing.py` |
| `core.params` | `core.secrets` | `back/core/params/internal_secrets.py`, `back/core/params/params_service.py` |
| `core.params` | `core.settings` | `back/core/params/middleware.py`, `back/core/params/runtime_settings.py` |
| `core.params` | `core.user` | `back/core/params/router.py` |
| `core.params` | `core.util` | `back/core/params/dbadmin.py`, `back/core/params/native_listing.py`, `back/core/params/params_service.py` |
| `core.preview` | `core.secrets` | `back/core/preview/model3d.py`, `back/core/preview/pdf.py`, `back/core/preview/svg.py` |
| `core.preview` | `core.settings` | `back/core/preview/model3d.py`, `back/core/preview/pdf.py`, `back/core/preview/svg.py`, `back/core/preview/thumbnails.py` |
| `core.preview` | `core.user` | `back/core/preview/web.py` |
| `core.preview` | `core.util` | `back/core/preview/model3d.py`, `back/core/preview/pdf.py`, `back/core/preview/svg.py` |
| `core.rate_limit` | `core.params` | `back/core/rate_limit.py` |
| `core.storage` | `core.database` | `back/core/storage/derivatives.py`, `back/core/storage/lifecycle.py`, `back/core/storage/models.py`, `back/core/storage/names.py`, `back/core/storage/registry.py` |
| `core.storage` | `core.dbadmin` | `back/core/storage/dbadmin.py` |
| `core.storage` | `core.native_runtime` | `back/core/storage/derivatives.py` |
| `core.storage` | `core.params` | `back/core/storage/resources.py` |
| `core.storage` | `core.settings` | `back/core/storage/disk.py`, `back/core/storage/identity.py`, `back/core/storage/migration.py` |
| `core.storage` | `core.user` | `back/core/storage/registry.py` |
| `core.storage` | `core.util` | `back/core/storage/derivatives.py`, `back/core/storage/identity.py`, `back/core/storage/lifecycle.py`, `back/core/storage/migration.py`, `back/core/storage/registry.py`, `back/core/storage/resources.py` |
| `core.team` | `core.authorize` | `back/core/team/router.py`, `back/core/team/service.py` |
| `core.team` | `core.database` | `back/core/team/__init__.py`, `back/core/team/models.py`, `back/core/team/router.py`, `back/core/team/service.py` |
| `core.team` | `core.user` | `back/core/team/router.py`, `back/core/team/service.py` |
| `core.user` | `core.authorize` | `back/core/user/authContextMiddleware.py`, `back/core/user/auth_service.py`, `back/core/user/router.py`, `back/core/user/user_service.py` |
| `core.user` | `core.database` | `back/core/user/auth_service.py`, `back/core/user/browser_session_transport.py`, `back/core/user/help_service.py`, `back/core/user/invitation_service.py`, `back/core/user/mfa_service.py`, `back/core/user/models.py`, `back/core/user/refresh_session_service.py`, `back/core/user/router.py`, `back/core/user/token_service.py`, `back/core/user/user_service.py` |
| `core.user` | `core.i18n` | `back/core/user/auth_service.py`, `back/core/user/dependencies.py`, `back/core/user/invitation_service.py`, `back/core/user/platform_mail.py`, `back/core/user/router.py`, `back/core/user/user_service.py` |
| `core.user` | `core.native_runtime` | `back/core/user/auth_service.py`, `back/core/user/browser_session_transport.py`, `back/core/user/mfa_service.py`, `back/core/user/refresh_session_service.py` |
| `core.user` | `core.params` | `back/core/user/platform_mail.py`, `back/core/user/user_service.py` |
| `core.user` | `core.rate_limit` | `back/core/user/router.py` |
| `core.user` | `core.secrets` | `back/core/user/authContextMiddleware.py`, `back/core/user/auth_service.py`, `back/core/user/browser_session_transport.py`, `back/core/user/mfa_service.py`, `back/core/user/refresh_session_service.py`, `back/core/user/router.py` |
| `core.user` | `core.team` | `back/core/user/user_service.py` |
| `core.user` | `core.util` | `back/core/user/mfa_service.py`, `back/core/user/models.py`, `back/core/user/token_service.py` |

## Dépendances frontend inter-modules

| Source | Cible | Fichiers |
|---|---|---|
| `app/agent` | `core/api` | `front/app/agent/components/AgentAvatar.vue`, `front/app/agent/components/AgentSelect.vue`, `front/app/agent/composables/useAgentMcp.ts`, `front/app/agent/composables/useHarnessLogs.ts`, `front/app/agent/services/agentDialogueService.ts`, `front/app/agent/services/agentSelectionService.ts`, `front/app/agent/services/agentService.ts`, `front/app/agent/services/mcpTokenService.ts`, `front/app/agent/services/teamService.ts`, `front/app/agent/stores/agentStore.ts` |
| `app/agent` | `core/authorize` | `front/app/agent/components/AgentTitlesPanel.vue`, `front/app/agent/navigation.ts` |
| `app/agent` | `core/navigation` | `front/app/agent/navigation.ts` |
| `app/agent` | `core/team` | `front/app/agent/components/TeamAgentMembers.vue`, `front/app/agent/stores/agentStore.ts`, `front/app/agent/team.ts` |
| `app/agent` | `core/util` | `front/app/agent/components/AgentAvatar.vue`, `front/app/agent/components/AgentCard.vue`, `front/app/agent/components/AgentMcpPanel.vue`, `front/app/agent/components/AgentTitlesPanel.vue`, `front/app/agent/components/AvatarGenerationDialog.vue`, `front/app/agent/composables/useAgentMcp.ts`, `front/app/agent/composables/useHarnessLogs.ts`, `front/app/agent/index.ts`, `front/app/agent/richContent.ts`, `front/app/agent/services/agentDialogueService.ts`, `front/app/agent/services/agentOptionGroups.ts`, `front/app/agent/services/agentService.ts`, `front/app/agent/services/teamService.ts`, `front/app/agent/stores/agentStore.ts` |
| `app/browser` | `app/connection` | `front/app/browser/stores/browserSettingsStore.ts` |
| `app/browser` | `core/api` | `front/app/browser/services/browserService.ts` |
| `app/browser` | `core/authorize` | `front/app/browser/navigation.ts`, `front/app/browser/stores/browserSettingsStore.ts` |
| `app/browser` | `core/navigation` | `front/app/browser/navigation.ts`, `front/app/browser/pages/settings.vue` |
| `app/browser` | `core/params` | `front/app/browser/pages/settings.vue`, `front/app/browser/settingsFields.ts` |
| `app/browser` | `core/user` | `front/app/browser/stores/browserSettingsStore.ts` |
| `app/browser` | `core/util` | `front/app/browser/pages/settings.vue` |
| `app/calendar` | `app/agent` | `front/app/calendar/components/CalendarWorkspace.vue` |
| `app/calendar` | `app/goal` | `front/app/calendar/components/CalendarWorkspace.vue`, `front/app/calendar/services/calendarService.ts` |
| `app/calendar` | `app/memory` | `front/app/calendar/components/CalendarEventEditor.vue`, `front/app/calendar/components/CalendarEventPanel.vue`, `front/app/calendar/components/CalendarWorkspace.vue`, `front/app/calendar/services/calendarService.ts` |
| `app/calendar` | `core/api` | `front/app/calendar/components/CalendarEventEditor.vue`, `front/app/calendar/components/CalendarEventPanel.vue`, `front/app/calendar/components/CalendarEventTasks.vue`, `front/app/calendar/components/CalendarResourceDialog.vue`, `front/app/calendar/components/CalendarSettings.vue`, `front/app/calendar/components/CalendarSyncMonitor.vue`, `front/app/calendar/components/CalendarWorkspace.vue`, `front/app/calendar/services/calendarService.ts`, `front/app/calendar/stores/calendarCatalogueStore.ts` |
| `app/calendar` | `core/authorize` | `front/app/calendar/components/CalendarEventEditor.vue`, `front/app/calendar/components/CalendarEventTasks.vue`, `front/app/calendar/components/CalendarSettings.vue`, `front/app/calendar/components/CalendarWorkspace.vue`, `front/app/calendar/navigation.ts` |
| `app/calendar` | `core/navigation` | `front/app/calendar/navigation.ts` |
| `app/calendar` | `core/user` | `front/app/calendar/components/CalendarWorkspace.vue` |
| `app/calendar` | `core/util` | `front/app/calendar/calendarDates.ts`, `front/app/calendar/components/CalendarBoard.vue`, `front/app/calendar/components/CalendarColorSelect.vue`, `front/app/calendar/components/CalendarConfirmDialog.vue`, `front/app/calendar/components/CalendarEventChip.vue`, `front/app/calendar/components/CalendarEventEditor.vue`, `front/app/calendar/components/CalendarEventPanel.vue`, `front/app/calendar/components/CalendarEventTasks.vue`, `front/app/calendar/components/CalendarResourceDialog.vue`, `front/app/calendar/components/CalendarRowMenu.vue`, `front/app/calendar/components/CalendarSettings.vue`, `front/app/calendar/components/CalendarWorkspace.vue`, `front/app/calendar/presentation.ts`, `front/app/calendar/richContent.ts`, `front/app/calendar/stores/calendarCatalogueStore.ts` |
| `app/chat` | `app/agent` | `front/app/chat/components/RoomCreateDialog.vue`, `front/app/chat/components/RoomList.vue`, `front/app/chat/services/chatService.ts`, `front/app/chat/types.ts` |
| `app/chat` | `app/conversation` | `front/app/chat/components/AgentExecutionTrace.vue` |
| `app/chat` | `app/task` | `front/app/chat/components/AgentExecutionTrace.vue`, `front/app/chat/components/AgentTasksPanel.vue`, `front/app/chat/components/CompactTaskOperations.vue`, `front/app/chat/liveState.ts`, `front/app/chat/runtimeState.ts`, `front/app/chat/types.ts` |
| `app/chat` | `app/topic` | `front/app/chat/components/AgentTasksPanel.vue`, `front/app/chat/components/Composer.vue`, `front/app/chat/components/MessageTimeline.vue`, `front/app/chat/components/RoomCreateDialog.vue`, `front/app/chat/components/RoomPreferencesDialog.vue` |
| `app/chat` | `core/api` | `front/app/chat/availability.ts`, `front/app/chat/code/services/codeService.ts`, `front/app/chat/components/AgentExecutionTrace.vue`, `front/app/chat/components/AgentTasksPanel.vue`, `front/app/chat/components/ChatIdentityMappings.vue`, `front/app/chat/components/ChatNotificationBootstrap.vue`, `front/app/chat/components/ConversationDocumentsPanel.vue`, `front/app/chat/components/ConversationProcessesPanel.vue`, `front/app/chat/components/DocumentConversationPanel.vue`, `front/app/chat/components/MessageResourcePreviews.vue`, `front/app/chat/components/MessageTimeline.vue`, `front/app/chat/pages/index.vue`, `front/app/chat/services/chatService.ts`, `front/app/chat/stores/chat.ts`, `front/app/chat/stores/inbox.ts`, `front/app/chat/useChatAvatar.ts`, `front/app/chat/useComposerDraft.ts` |
| `app/chat` | `core/authorize` | `front/app/chat/availability.ts`, `front/app/chat/code/components/CodeWorkspaceDialog.vue`, `front/app/chat/components/AgentExecutionTrace.vue`, `front/app/chat/components/AgentTasksPanel.vue`, `front/app/chat/components/ChatNotificationBootstrap.vue`, `front/app/chat/components/DocumentConversationPanel.vue`, `front/app/chat/components/MessageResourcePreviews.vue`, `front/app/chat/navigation.ts`, `front/app/chat/pages/index.vue`, `front/app/chat/stores/chat.ts` |
| `app/chat` | `core/navigation` | `front/app/chat/navigation.ts`, `front/app/chat/pages/index.vue` |
| `app/chat` | `core/params` | `front/app/chat/settings.ts` |
| `app/chat` | `core/user` | `front/app/chat/code/components/CodeEditorHost.vue`, `front/app/chat/components/ChatProfilePreferences.vue`, `front/app/chat/components/MessageResourcePreviews.vue`, `front/app/chat/components/RoomList.vue`, `front/app/chat/useComposerDraft.ts` |
| `app/chat` | `core/util` | `front/app/chat/code/components/CodeWorkspaceDialog.vue`, `front/app/chat/code/components/CodeWorkspacePane.vue`, `front/app/chat/code/components/RepositoryBrowser.vue`, `front/app/chat/components/AgentTasksPanel.vue`, `front/app/chat/components/ChatDocumentPane.vue`, `front/app/chat/components/ChatDocumentSearchDialog.vue`, `front/app/chat/components/ChatExecutionDetails.vue`, `front/app/chat/components/Composer.vue`, `front/app/chat/components/ConversationDocumentDialog.vue`, `front/app/chat/components/ConversationDocumentsPanel.vue`, `front/app/chat/components/ConversationProcessDialog.vue`, `front/app/chat/components/ConversationProcessesPanel.vue`, `front/app/chat/components/DocumentConversationPanel.vue`, `front/app/chat/components/InteractionChoice.vue`, `front/app/chat/components/InternalParticipantAvatar.vue`, `front/app/chat/components/MarkdownAttachmentPreview.vue`, `front/app/chat/components/MessageResourcePreviews.vue`, `front/app/chat/components/MessageTimeline.vue`, `front/app/chat/components/RoomCreateDialog.vue`, `front/app/chat/components/RoomList.vue`, `front/app/chat/components/RoomPreferencesDialog.vue`, `front/app/chat/components/SafeMessageContent.vue`, `front/app/chat/conversationPanel.ts`, `front/app/chat/pages/index.vue`, `front/app/chat/richContent.ts`, `front/app/chat/services/chatService.ts`, `front/app/chat/stores/chat.ts`, `front/app/chat/types.ts`, `front/app/chat/useChatAvatar.ts` |
| `app/chat` | `core/websocket` | `front/app/chat/components/AgentExecutionTrace.vue`, `front/app/chat/components/AgentTasksPanel.vue`, `front/app/chat/components/ConversationDocumentsPanel.vue`, `front/app/chat/components/ConversationProcessesPanel.vue`, `front/app/chat/components/DocumentConversationPanel.vue`, `front/app/chat/pages/index.vue`, `front/app/chat/stores/chat.ts`, `front/app/chat/stores/inbox.ts`, `front/app/chat/useDeepConversation.ts`, `front/app/chat/useMessagePreviewFreshness.ts` |
| `app/connection` | `app/agent` | `front/app/connection/components/ActionAuthorizations.vue`, `front/app/connection/components/AuthorizationManager.vue`, `front/app/connection/components/ConnectionForm.vue`, `front/app/connection/components/ConnectionList.vue`, `front/app/connection/components/MailInboundJournal.vue`, `front/app/connection/components/RuntimePermissions.vue`, `front/app/connection/index.ts`, `front/app/connection/pages/mail.vue`, `front/app/connection/pages/permissions.vue`, `front/app/connection/services/permissionDashboardSources.ts` |
| `app/connection` | `app/calendar` | `front/app/connection/pages/calendars.vue`, `front/app/connection/services/calendarService.ts` |
| `app/connection` | `app/console` | `front/app/connection/components/ConnectionForm.vue`, `front/app/connection/components/ConsoleSoftwareBadges.vue` |
| `app/connection` | `app/services` | `front/app/connection/components/AuthorizationManager.vue`, `front/app/connection/components/ConnectionForm.vue`, `front/app/connection/components/ConnectionList.vue`, `front/app/connection/services/connectionService.ts` |
| `app/connection` | `core/api` | `front/app/connection/availability.ts`, `front/app/connection/components/McpOAuthConnection.vue`, `front/app/connection/pages/oauth-callback.vue`, `front/app/connection/pages/permissions.vue`, `front/app/connection/services/connectionService.ts`, `front/app/connection/services/mailService.ts`, `front/app/connection/services/mcpOAuthService.ts`, `front/app/connection/services/permissionDashboardSources.ts`, `front/app/connection/services/permissionService.ts`, `front/app/connection/stores/connectionStore.ts` |
| `app/connection` | `core/authorize` | `front/app/connection/availability.ts`, `front/app/connection/components/ActionAuthorizations.vue`, `front/app/connection/components/AuthorizationManager.vue`, `front/app/connection/components/ConnectionForm.vue`, `front/app/connection/components/ConnectionList.vue`, `front/app/connection/components/MailInboundJournal.vue`, `front/app/connection/components/PermissionDashboardPanel.vue`, `front/app/connection/components/RuntimePermissions.vue`, `front/app/connection/navigation.ts`, `front/app/connection/pages/mail.vue`, `front/app/connection/services/permissionDashboardSources.ts` |
| `app/connection` | `core/navigation` | `front/app/connection/navigation.ts`, `front/app/connection/pages/mail.vue` |
| `app/connection` | `core/util` | `front/app/connection/components/ActionAuthorizations.vue`, `front/app/connection/components/ConnectionForm.vue`, `front/app/connection/components/ConnectionList.vue`, `front/app/connection/components/ConnectionTestButton.vue`, `front/app/connection/components/ConsoleSoftwareBadges.vue`, `front/app/connection/components/FunctionPolicyToggle.vue`, `front/app/connection/components/MailInboundJournal.vue`, `front/app/connection/components/PermissionToolBrowser.vue`, `front/app/connection/components/RuntimePermissions.vue`, `front/app/connection/index.ts`, `front/app/connection/pages/mail.vue`, `front/app/connection/pages/permissions.vue`, `front/app/connection/permissionPresentation.ts`, `front/app/connection/services/connectionService.ts`, `front/app/connection/stores/connectionStore.ts` |
| `app/console` | `core/api` | `front/app/console/navigation.ts`, `front/app/console/services/consoleService.ts`, `front/app/console/stores/consoleStore.ts` |
| `app/console` | `core/authorize` | `front/app/console/navigation.ts`, `front/app/console/pages/executor.vue` |
| `app/console` | `core/navigation` | `front/app/console/navigation.ts`, `front/app/console/pages/executor.vue` |
| `app/console` | `core/util` | `front/app/console/pages/executor.vue`, `front/app/console/stores/consoleStore.ts` |
| `app/conversation` | `app/agent` | `front/app/conversation/components/ConversationHistory.vue`, `front/app/conversation/components/ConversationRoundDetail.vue` |
| `app/conversation` | `app/lab` | `front/app/conversation/components/ConversationRoundDetail.vue` |
| `app/conversation` | `app/llm` | `front/app/conversation/components/ConversationExecutionDetails.vue`, `front/app/conversation/components/ConversationHistory.vue`, `front/app/conversation/components/ConversationRoundDetail.vue`, `front/app/conversation/index.ts`, `front/app/conversation/services/conversationService.ts`, `front/app/conversation/types.ts` |
| `app/conversation` | `app/task` | `front/app/conversation/components/ConversationExecutionDetails.vue`, `front/app/conversation/components/ConversationRoundDetail.vue`, `front/app/conversation/types.ts` |
| `app/conversation` | `app/topic` | `front/app/conversation/components/ConversationHistory.vue`, `front/app/conversation/components/ConversationRoundDetail.vue` |
| `app/conversation` | `core/api` | `front/app/conversation/components/ConversationRoundDetail.vue`, `front/app/conversation/components/DeliveryResolution.vue`, `front/app/conversation/services/conversationService.ts` |
| `app/conversation` | `core/authorize` | `front/app/conversation/components/ContactAuthorization.vue`, `front/app/conversation/components/ConversationHistory.vue`, `front/app/conversation/components/ConversationRoundDetail.vue` |
| `app/conversation` | `core/util` | `front/app/conversation/components/ConversationExecutionDetails.vue`, `front/app/conversation/components/ConversationHistory.vue`, `front/app/conversation/components/ConversationRoundDetail.vue`, `front/app/conversation/components/DeliveryResolution.vue`, `front/app/conversation/index.ts`, `front/app/conversation/richContent.ts` |
| `app/dataset` | `app/share` | `front/app/dataset/components/DatasetEditor.vue`, `front/app/dataset/components/DatasetSharing.vue`, `front/app/dataset/services/datasetService.ts`, `front/app/dataset/types.ts` |
| `app/dataset` | `core/api` | `front/app/dataset/services/datasetService.ts` |
| `app/dataset` | `core/authorize` | `front/app/dataset/components/DatasetEditor.vue` |
| `app/dataset` | `core/navigation` | `front/app/dataset/navigation.ts` |
| `app/dataset` | `core/util` | `front/app/dataset/components/DatasetDialog.vue`, `front/app/dataset/components/DatasetEditor.vue`, `front/app/dataset/richContent.ts` |
| `app/document` | `app/agent` | `front/app/document/components/DocumentClassificationActions.vue`, `front/app/document/components/DocumentEditor.vue`, `front/app/document/components/DocumentHistoryDialog.vue`, `front/app/document/components/DocumentLibraryPage.vue`, `front/app/document/components/DocumentSharingPanel.vue`, `front/app/document/components/DocumentTopicNavigation.vue` |
| `app/document` | `app/share` | `front/app/document/components/DocumentBulkDialog.vue`, `front/app/document/components/DocumentEditor.vue`, `front/app/document/components/DocumentLibraryFilters.vue`, `front/app/document/components/DocumentLibraryPage.vue`, `front/app/document/components/DocumentSharingPanel.vue`, `front/app/document/services/documentService.ts`, `front/app/document/types.ts` |
| `app/document` | `app/topic` | `front/app/document/components/DocumentClassificationActions.vue`, `front/app/document/components/DocumentTopicNavigation.vue` |
| `app/document` | `core/api` | `front/app/document/components/DocumentBulkList.vue`, `front/app/document/components/DocumentClassificationActions.vue`, `front/app/document/components/DocumentEditor.vue`, `front/app/document/components/DocumentFolderCollection.vue`, `front/app/document/components/DocumentFolderThumbnail.vue`, `front/app/document/components/DocumentImportDialog.vue`, `front/app/document/components/DocumentLibraryNavigation.vue`, `front/app/document/components/DocumentResourceEmbed.vue`, `front/app/document/components/DocumentThumbnail.vue`, `front/app/document/services/documentService.ts`, `front/app/document/stores/documentIcons.ts`, `front/app/document/stores/documentMutations.ts` |
| `app/document` | `core/authorize` | `front/app/document/components/DocumentBulkList.vue`, `front/app/document/components/DocumentClassificationActions.vue`, `front/app/document/components/DocumentEditor.vue`, `front/app/document/components/DocumentIcon.vue`, `front/app/document/components/DocumentImportDialog.vue`, `front/app/document/components/DocumentLibraryNavigation.vue`, `front/app/document/components/DocumentLibraryPage.vue`, `front/app/document/components/DocumentRowMenu.vue`, `front/app/document/components/DocumentTagRow.vue`, `front/app/document/components/DocumentThumbnail.vue`, `front/app/document/components/DocumentTopicNavigation.vue`, `front/app/document/navigation.ts` |
| `app/document` | `core/navigation` | `front/app/document/components/DocumentLibraryNavigation.vue`, `front/app/document/components/DocumentLibraryPage.vue`, `front/app/document/components/DocumentTopicNavigation.vue`, `front/app/document/navigation.ts` |
| `app/document` | `core/user` | `front/app/document/components/DocumentEditor.vue`, `front/app/document/components/DocumentLibraryNavigation.vue` |
| `app/document` | `core/util` | `front/app/document/components/DocumentApplication.vue`, `front/app/document/components/DocumentApplicationBlock.vue`, `front/app/document/components/DocumentAttachments.vue`, `front/app/document/components/DocumentBulkDialog.vue`, `front/app/document/components/DocumentBulkList.vue`, `front/app/document/components/DocumentClassificationActions.vue`, `front/app/document/components/DocumentDialog.vue`, `front/app/document/components/DocumentEditor.vue`, `front/app/document/components/DocumentFolderCollection.vue`, `front/app/document/components/DocumentFolderSelect.vue`, `front/app/document/components/DocumentFolderThumbnail.vue`, `front/app/document/components/DocumentFormatsDialog.vue`, `front/app/document/components/DocumentHistoryDialog.vue`, `front/app/document/components/DocumentImportDialog.vue`, `front/app/document/components/DocumentLibraryDocument.vue`, `front/app/document/components/DocumentLibraryNavigation.vue`, `front/app/document/components/DocumentLibraryPage.vue`, `front/app/document/components/DocumentResourceEmbed.vue`, `front/app/document/components/DocumentRowMenu.vue`, `front/app/document/components/DocumentSharingPanel.vue`, `front/app/document/components/DocumentSummaryPanel.vue`, `front/app/document/components/DocumentTagIcon.vue`, `front/app/document/components/DocumentTagIconPicker.vue`, `front/app/document/components/DocumentTagRow.vue`, `front/app/document/components/DocumentTextEmbed.vue`, `front/app/document/components/DocumentThumbnail.vue`, `front/app/document/components/DocumentTopicNavigation.vue`, `front/app/document/data/ContentEditor.vue`, `front/app/document/data/index.ts`, `front/app/document/documentAppResources.ts`, `front/app/document/documentAppSandbox.ts`, `front/app/document/documentEditor.ts`, `front/app/document/documentFolders.ts`, `front/app/document/documentFormats.ts`, `front/app/document/index.ts`, `front/app/document/libraryShortcuts.ts`, `front/app/document/mindmap/MindMapEditor.vue`, `front/app/document/mindmap/content.ts`, `front/app/document/mindmap/graphic.ts`, `front/app/document/mindmap/search.ts`, `front/app/document/pluginHost.ts`, `front/app/document/richContent.ts`, `front/app/document/services/documentService.ts`, `front/app/document/stores/documentFormatStore.ts`, `front/app/document/tagEmojiCatalog.ts`, `front/app/document/tagIcon.ts`, `front/app/document/text/index.ts`, `front/app/document/useDocumentBranches.ts` |
| `app/document` | `core/websocket` | `front/app/document/components/DocumentApplication.vue`, `front/app/document/components/DocumentBulkList.vue`, `front/app/document/components/DocumentEditor.vue`, `front/app/document/components/DocumentLibraryNavigation.vue`, `front/app/document/components/DocumentLibraryPage.vue`, `front/app/document/components/DocumentResourceEmbed.vue`, `front/app/document/components/DocumentThumbnail.vue` |
| `app/dream` | `app/llm` | `front/app/dream/pages/index.vue`, `front/app/dream/types.ts` |
| `app/dream` | `core/api` | `front/app/dream/services/dreamService.ts` |
| `app/dream` | `core/authorize` | `front/app/dream/navigation.ts`, `front/app/dream/pages/index.vue` |
| `app/dream` | `core/navigation` | `front/app/dream/navigation.ts`, `front/app/dream/pages/index.vue` |
| `app/dream` | `core/util` | `front/app/dream/pages/index.vue` |
| `app/dream` | `core/websocket` | `front/app/dream/pages/index.vue` |
| `app/file_share` | `app/agent` | `front/app/file_share/components/FileIndexSettings.vue`, `front/app/file_share/components/FileTile.vue`, `front/app/file_share/pages/index.vue` |
| `app/file_share` | `core/api` | `front/app/file_share/components/FileEntryActions.vue`, `front/app/file_share/pages/index.vue`, `front/app/file_share/pages/settings.vue`, `front/app/file_share/services/fileBrowserService.ts`, `front/app/file_share/services/fileIndexService.ts`, `front/app/file_share/services/mailBrowserService.ts` |
| `app/file_share` | `core/authorize` | `front/app/file_share/components/FileEntryActions.vue`, `front/app/file_share/components/FileIndexSettings.vue`, `front/app/file_share/navigation.ts`, `front/app/file_share/pages/index.vue`, `front/app/file_share/pages/settings.vue` |
| `app/file_share` | `core/navigation` | `front/app/file_share/navigation.ts` |
| `app/file_share` | `core/util` | `front/app/file_share/components/AgentFileBrowser.vue`, `front/app/file_share/components/FileEntryActions.vue`, `front/app/file_share/components/FileIndexPanel.vue`, `front/app/file_share/components/FileTile.vue`, `front/app/file_share/components/MailMessageDialog.vue`, `front/app/file_share/pages/index.vue`, `front/app/file_share/pages/settings.vue`, `front/app/file_share/presentation.ts`, `front/app/file_share/richContent.ts`, `front/app/file_share/services/fileBrowserService.ts`, `front/app/file_share/stores/fileSchemeStore.ts` |
| `app/goal` | `app/agent` | `front/app/goal/components/GoalOverview.vue`, `front/app/goal/pages/index.vue` |
| `app/goal` | `core/api` | `front/app/goal/components/GoalCategoryManager.vue`, `front/app/goal/pages/index.vue`, `front/app/goal/services/categoryService.ts`, `front/app/goal/services/goalService.ts`, `front/app/goal/stores/goalCategoryStore.ts`, `front/app/goal/stores/goalStore.ts` |
| `app/goal` | `core/authorize` | `front/app/goal/components/GoalAgendaPanel.vue`, `front/app/goal/components/GoalProcessRunButton.vue`, `front/app/goal/navigation.ts`, `front/app/goal/pages/index.vue`, `front/app/goal/stores/goalStore.ts` |
| `app/goal` | `core/navigation` | `front/app/goal/navigation.ts`, `front/app/goal/pages/index.vue` |
| `app/goal` | `core/user` | `front/app/goal/pages/index.vue`, `front/app/goal/stores/goalStore.ts` |
| `app/goal` | `core/util` | `front/app/goal/components/GoalAgendaPanel.vue`, `front/app/goal/components/GoalCategoryManager.vue`, `front/app/goal/components/GoalOverview.vue`, `front/app/goal/components/GoalProcessRunButton.vue`, `front/app/goal/components/GoalRecurrenceEditor.vue`, `front/app/goal/pages/index.vue`, `front/app/goal/presentation.ts`, `front/app/goal/richContent.ts`, `front/app/goal/stores/goalCategoryStore.ts` |
| `app/goal` | `core/websocket` | `front/app/goal/stores/goalStore.ts` |
| `app/harnesses` | `core/api` | `front/app/harnesses/services/harnessService.ts`, `front/app/harnesses/services/managerService.ts`, `front/app/harnesses/stores/harnessCatalogueStore.ts` |
| `app/harnesses` | `core/authorize` | `front/app/harnesses/components/HarnessCatalogGrid.vue`, `front/app/harnesses/components/HarnessEditor.vue`, `front/app/harnesses/components/HarnessExecutionSettings.vue`, `front/app/harnesses/components/HarnessManagedProviders.vue`, `front/app/harnesses/components/HarnessManagerConfiguration.vue` |
| `app/harnesses` | `core/params` | `front/app/harnesses/components/HarnessEditor.vue`, `front/app/harnesses/components/HarnessManagedProviders.vue`, `front/app/harnesses/components/HarnessPipelineSettings.vue`, `front/app/harnesses/components/HarnessPreferences.vue`, `front/app/harnesses/components/TaskExecutionSettings.vue`, `front/app/harnesses/managedSettings.ts`, `front/app/harnesses/runtimeSettings.ts`, `front/app/harnesses/settings.ts` |
| `app/harnesses` | `core/util` | `front/app/harnesses/components/HarnessCatalogGrid.vue`, `front/app/harnesses/components/HarnessEditor.vue`, `front/app/harnesses/components/HarnessExecutionSettings.vue`, `front/app/harnesses/components/HarnessManagedProviders.vue`, `front/app/harnesses/components/HarnessManagerConfiguration.vue`, `front/app/harnesses/components/HarnessManagerHelp.vue`, `front/app/harnesses/components/HarnessManagerRelease.vue`, `front/app/harnesses/settings.ts`, `front/app/harnesses/stores/harnessCatalogueStore.ts` |
| `app/incident` | `core/api` | `front/app/incident/pages/index.vue`, `front/app/incident/services/incidentService.ts` |
| `app/incident` | `core/authorize` | `front/app/incident/navigation.ts`, `front/app/incident/pages/index.vue` |
| `app/incident` | `core/navigation` | `front/app/incident/navigation.ts`, `front/app/incident/pages/index.vue` |
| `app/incident` | `core/util` | `front/app/incident/pages/index.vue` |
| `app/index` | `app/agent` | `front/app/index/components/AgentPreview.vue`, `front/app/index/components/AgentWorkspace.vue`, `front/app/index/components/DashboardAgentTable.vue`, `front/app/index/components/DashboardLiveActivity.vue`, `front/app/index/components/HomeAgentProfile.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/composables/useAgentHarnessRuntime.ts`, `front/app/index/pages/agent.vue` |
| `app/index` | `app/connection` | `front/app/index/pages/services.vue` |
| `app/index` | `app/conversation` | `front/app/index/pages/task.vue` |
| `app/index` | `app/harnesses` | `front/app/index/components/AgentWorkspace.vue`, `front/app/index/composables/useAgentHarnessRuntime.ts` |
| `app/index` | `app/llm` | `front/app/index/components/AgentWorkspace.vue`, `front/app/index/components/DashboardLiveActivity.vue`, `front/app/index/components/Sidebar.vue`, `front/app/index/pages/task.vue` |
| `app/index` | `app/onboarding` | `front/app/index/components/HomeActionCenter.vue`, `front/app/index/pages/index.vue`, `front/app/index/pages/welcome.vue` |
| `app/index` | `app/process` | `front/app/index/pages/task.vue` |
| `app/index` | `app/services` | `front/app/index/pages/services.vue`, `front/app/index/pages/tool-inventory.vue` |
| `app/index` | `app/task` | `front/app/index/components/DashboardLiveActivity.vue`, `front/app/index/pages/task.vue` |
| `app/index` | `app/voice` | `front/app/index/pages/task.vue` |
| `app/index` | `core/api` | `front/app/index/components/AgentWorkspace.vue`, `front/app/index/composables/useAgentHarnessRuntime.ts`, `front/app/index/pages/agent.vue`, `front/app/index/pages/task.vue`, `front/app/index/services/dashboardService.ts`, `front/app/index/services/homeService.ts`, `front/app/index/stores/dashboardStore.ts` |
| `app/index` | `core/authorize` | `front/app/index/components/AgentWorkspace.vue`, `front/app/index/components/DashboardLiveActivity.vue`, `front/app/index/components/HomeActionCenter.vue`, `front/app/index/components/HomeConnected.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/navigation.ts`, `front/app/index/pages/agent.vue`, `front/app/index/pages/index.vue`, `front/app/index/pages/services.vue`, `front/app/index/pages/task.vue`, `front/app/index/pages/welcome.vue`, `front/app/index/stores/dashboardStore.ts` |
| `app/index` | `core/navigation` | `front/app/index/components/HomeActionCenter.vue`, `front/app/index/components/HomeConnected.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/components/MainLayout.vue`, `front/app/index/components/Sidebar.vue`, `front/app/index/navigation.ts`, `front/app/index/pages/agent.vue`, `front/app/index/pages/services.vue`, `front/app/index/pages/task.vue` |
| `app/index` | `core/params` | `front/app/index/components/AgentWorkspace.vue` |
| `app/index` | `core/settings` | `front/app/index/components/HomePublic.vue`, `front/app/index/components/MainLayout.vue`, `front/app/index/components/Sidebar.vue`, `front/app/index/components/SidebarFooter.vue`, `front/app/index/environmentPresentation.ts`, `front/app/index/navigation.ts`, `front/app/index/pages/about.vue`, `front/app/index/pages/graphic-reference.vue`, `front/app/index/pages/tool-inventory.vue`, `front/app/index/router.ts` |
| `app/index` | `core/team` | `front/app/index/components/AgentWorkspace.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/pages/agent.vue` |
| `app/index` | `core/user` | `front/app/index/components/HomeActionCenter.vue`, `front/app/index/components/HomePublic.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/components/MainLayout.vue`, `front/app/index/pages/index.vue`, `front/app/index/pages/welcome.vue`, `front/app/index/stores/dashboardStore.ts` |
| `app/index` | `core/util` | `front/app/index/components/AgentPreview.vue`, `front/app/index/components/AgentWorkspace.vue`, `front/app/index/components/DashboardAgentTable.vue`, `front/app/index/components/DashboardLiveActivity.vue`, `front/app/index/components/DashboardUsageChart.vue`, `front/app/index/components/HomeActionCenter.vue`, `front/app/index/components/HomeAgentProfile.vue`, `front/app/index/components/HomeConnected.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/composables/useAgentHarnessRuntime.ts`, `front/app/index/environmentPresentation.ts`, `front/app/index/graphic-reference/GalleryDialogCard.vue`, `front/app/index/graphic-reference/GalleryForms.vue`, `front/app/index/graphic-reference/GalleryNavigation.vue`, `front/app/index/graphic-reference/GalleryPatterns.vue`, `front/app/index/index.ts`, `front/app/index/pages/about.vue`, `front/app/index/pages/agent.vue`, `front/app/index/pages/graphic-reference.vue`, `front/app/index/pages/license.vue`, `front/app/index/pages/services.vue`, `front/app/index/pages/task.vue` |
| `app/index` | `core/websocket` | `front/app/index/components/DashboardLiveActivity.vue` |
| `app/lab` | `app/task` | `front/app/lab/pages/ai-evaluations.vue` |
| `app/lab` | `core/api` | `front/app/lab/components/LabComparisonDialog.vue`, `front/app/lab/components/LabHumanReviewDialog.vue`, `front/app/lab/components/LabSyntheticDatasetDialog.vue`, `front/app/lab/components/LabWorkbench.vue`, `front/app/lab/services/dispatcherEvaluationService.ts`, `front/app/lab/services/evaluationService.ts`, `front/app/lab/services/labWorkbenchService.ts`, `front/app/lab/services/mechanismEvaluationService.ts`, `front/app/lab/services/processCampaignService.ts` |
| `app/lab` | `core/authorize` | `front/app/lab/access.ts`, `front/app/lab/components/TaskLabCaptureMenu.vue`, `front/app/lab/pages/[section].vue`, `front/app/lab/pages/ai-evaluations.vue`, `front/app/lab/pages/index.vue`, `front/app/lab/pages/processes.vue` |
| `app/lab` | `core/navigation` | `front/app/lab/navigation.ts`, `front/app/lab/pages/ai-evaluations.vue`, `front/app/lab/pages/index.vue` |
| `app/lab` | `core/util` | `front/app/lab/components/LabCaptureConfirmation.vue`, `front/app/lab/components/LabComparisonDialog.vue`, `front/app/lab/components/LabCostComparison.vue`, `front/app/lab/components/LabDatasetCaptureDialog.vue`, `front/app/lab/components/LabHumanReviewDialog.vue`, `front/app/lab/components/LabResultsPanel.vue`, `front/app/lab/components/LabValueEditor.vue`, `front/app/lab/components/LabWorkbench.vue`, `front/app/lab/components/MemoryExtractionCaseEditor.vue`, `front/app/lab/components/TopicMessageRangeImportDialog.vue`, `front/app/lab/pages/ai-evaluations.vue`, `front/app/lab/pages/index.vue`, `front/app/lab/pages/processes.vue`, `front/app/lab/stores/evaluationStore.ts`, `front/app/lab/textPresentation.ts` |
| `app/llm` | `app/agent` | `front/app/llm/components/LlmActivityPanel.vue`, `front/app/llm/components/LlmCall.vue`, `front/app/llm/components/LlmCallDetails.vue`, `front/app/llm/presentation.ts` |
| `app/llm` | `core/api` | `front/app/llm/components/ExternalClientConfigDialog.vue`, `front/app/llm/components/LlmCallStopButton.vue`, `front/app/llm/components/LlmCalls.vue`, `front/app/llm/pages/usage.vue`, `front/app/llm/services/budgetService.ts`, `front/app/llm/services/llmCallService.ts`, `front/app/llm/services/llmProfileService.ts`, `front/app/llm/services/llmProviderService.ts`, `front/app/llm/services/personalLlmService.ts`, `front/app/llm/services/profileCatalogService.ts`, `front/app/llm/stores/llmProviderStore.ts`, `front/app/llm/useLlmCallProgress.ts` |
| `app/llm` | `core/authorize` | `front/app/llm/components/ConfiguredLlmManager.vue`, `front/app/llm/components/CustomProviderDialog.vue`, `front/app/llm/components/ExternalClientConfigButton.vue`, `front/app/llm/components/LlmActivityPanel.vue`, `front/app/llm/components/LlmCallStopButton.vue`, `front/app/llm/components/LlmCalls.vue`, `front/app/llm/components/LlmUsageManager.vue`, `front/app/llm/components/ProviderConfigPanel.vue`, `front/app/llm/components/ProviderListPanel.vue`, `front/app/llm/components/ProviderModelsPanel.vue`, `front/app/llm/components/ProviderWorkspace.vue`, `front/app/llm/navigation.ts`, `front/app/llm/pages/index.vue`, `front/app/llm/useLlmCallProgress.ts` |
| `app/llm` | `core/navigation` | `front/app/llm/navigation.ts`, `front/app/llm/pages/index.vue` |
| `app/llm` | `core/user` | `front/app/llm/components/SidebarBudget.vue`, `front/app/llm/pages/usage.vue`, `front/app/llm/tokenAction.ts`, `front/app/llm/userTab.ts` |
| `app/llm` | `core/util` | `front/app/llm/components/BudgetCreditRequests.vue`, `front/app/llm/components/BudgetGauge.vue`, `front/app/llm/components/ConfiguredLlmManager.vue`, `front/app/llm/components/ExternalClientConfigDialog.vue`, `front/app/llm/components/LlmActivityPanel.vue`, `front/app/llm/components/LlmCall.vue`, `front/app/llm/components/LlmCallDetails.vue`, `front/app/llm/components/LlmCallStopButton.vue`, `front/app/llm/components/LlmCallTaskDetail.vue`, `front/app/llm/components/LlmCalls.vue`, `front/app/llm/components/LlmUsageManager.vue`, `front/app/llm/components/ProviderConfigPanel.vue`, `front/app/llm/components/ProviderModelsPanel.vue`, `front/app/llm/components/ProviderQuotaPanel.vue`, `front/app/llm/components/ProviderWorkspace.vue`, `front/app/llm/components/SidebarBudget.vue`, `front/app/llm/index.ts`, `front/app/llm/pages/index.vue`, `front/app/llm/pages/usage.vue`, `front/app/llm/stores/llmProfileStore.ts`, `front/app/llm/stores/llmProviderStore.ts`, `front/app/llm/taskColors.ts`, `front/app/llm/useEditorVoice.ts` |
| `app/llm` | `core/websocket` | `front/app/llm/components/LlmActivityPanel.vue`, `front/app/llm/components/LlmCalls.vue`, `front/app/llm/useLlmCallProgress.ts` |
| `app/memory` | `app/agent` | `front/app/memory/pages/contacts.vue`, `front/app/memory/pages/index.vue`, `front/app/memory/richContent.ts` |
| `app/memory` | `app/document` | `front/app/memory/components/MemoryAttachmentButton.vue`, `front/app/memory/components/MemoryContentPreviews.vue`, `front/app/memory/components/MemoryFileResources.vue`, `front/app/memory/components/MemoryGraphNodeDetail.vue`, `front/app/memory/components/MemoryGraphRelations.vue`, `front/app/memory/components/MemoryItemHistory.vue`, `front/app/memory/components/MemoryItemThumbnail.vue`, `front/app/memory/components/MemoryLinkDialog.vue`, `front/app/memory/pages/index.vue`, `front/app/memory/services/memoryService.ts`, `front/app/memory/stores/memoryStore.ts`, `front/app/memory/types.ts` |
| `app/memory` | `app/share` | `front/app/memory/types.ts` |
| `app/memory` | `core/api` | `front/app/memory/components/ContactCreateDialog.vue`, `front/app/memory/components/ContactEditDialog.vue`, `front/app/memory/components/ContactSelect.vue`, `front/app/memory/components/MemoryFileResources.vue`, `front/app/memory/components/MemoryGraph.vue`, `front/app/memory/components/MemoryItemDialog.vue`, `front/app/memory/components/MemoryItemThumbnail.vue`, `front/app/memory/pages/contacts.vue`, `front/app/memory/pages/index.vue`, `front/app/memory/services/contactService.ts`, `front/app/memory/services/memoryService.ts`, `front/app/memory/useContactResource.ts` |
| `app/memory` | `core/authorize` | `front/app/memory/components/ContactSelect.vue`, `front/app/memory/components/MemoryDreamActions.vue`, `front/app/memory/components/MemoryItemDialog.vue`, `front/app/memory/navigation.ts`, `front/app/memory/pages/contacts.vue`, `front/app/memory/pages/index.vue`, `front/app/memory/useContactResource.ts` |
| `app/memory` | `core/navigation` | `front/app/memory/navigation.ts`, `front/app/memory/pages/contacts.vue`, `front/app/memory/pages/index.vue` |
| `app/memory` | `core/util` | `front/app/memory/components/ContactCreateDialog.vue`, `front/app/memory/components/ContactEditDialog.vue`, `front/app/memory/components/ContactResourceCard.vue`, `front/app/memory/components/ContactResourceDialog.vue`, `front/app/memory/components/MemoryAttachmentButton.vue`, `front/app/memory/components/MemoryContentPreviews.vue`, `front/app/memory/components/MemoryGraph.vue`, `front/app/memory/components/MemoryItemDialog.vue`, `front/app/memory/components/MemoryItemForm.vue`, `front/app/memory/components/MemoryItemHistory.vue`, `front/app/memory/components/MemoryItemThumbnail.vue`, `front/app/memory/pages/contacts.vue`, `front/app/memory/pages/index.vue`, `front/app/memory/richContent.ts`, `front/app/memory/services/memoryService.ts` |
| `app/memory` | `core/websocket` | `front/app/memory/components/MemoryGraph.vue`, `front/app/memory/components/MemoryItemDialog.vue`, `front/app/memory/stores/memoryStore.ts` |
| `app/onboarding` | `core/api` | `front/app/onboarding/components/FirstMission.vue`, `front/app/onboarding/services/firstMissionService.ts`, `front/app/onboarding/services/onboardingService.ts`, `front/app/onboarding/stores/onboardingStore.ts` |
| `app/onboarding` | `core/authorize` | `front/app/onboarding/components/FirstMission.vue`, `front/app/onboarding/setupAccess.ts` |
| `app/onboarding` | `core/params` | `front/app/onboarding/components/WelcomePage.vue` |
| `app/onboarding` | `core/user` | `front/app/onboarding/components/FirstMission.vue`, `front/app/onboarding/components/WelcomePage.vue` |
| `app/onboarding` | `core/util` | `front/app/onboarding/stores/onboardingStore.ts` |
| `app/plugin` | `core/api` | `front/app/plugin/services/pluginApi.ts`, `front/app/plugin/stores/pluginStore.ts` |
| `app/plugin` | `core/authorize` | `front/app/plugin/navigation.ts`, `front/app/plugin/pages/index.vue` |
| `app/plugin` | `core/navigation` | `front/app/plugin/navigation.ts`, `front/app/plugin/pages/index.vue` |
| `app/plugin` | `core/util` | `front/app/plugin/components/PluginCard.vue`, `front/app/plugin/components/PluginImportDialog.vue`, `front/app/plugin/pages/index.vue`, `front/app/plugin/stores/pluginStore.ts` |
| `app/process` | `app/agent` | `front/app/process/components/ExternalProcessEditor.vue`, `front/app/process/components/NativeProcessEditor.vue`, `front/app/process/components/ProcessAgentSelect.vue`, `front/app/process/components/ProcessRunsPanel.vue`, `front/app/process/components/ProcessSharingDraft.vue`, `front/app/process/services/processService.ts` |
| `app/process` | `app/dataset` | `front/app/process/services/nativeProcessService.ts` |
| `app/process` | `app/share` | `front/app/process/components/NativeProcessEditor.vue`, `front/app/process/components/ProcessSharingDraft.vue`, `front/app/process/services/nativeProcessService.ts` |
| `app/process` | `app/task` | `front/app/process/components/ProcessRunDetailContent.vue` |
| `app/process` | `core/api` | `front/app/process/services/catalogueService.ts`, `front/app/process/services/nativeProcessService.ts`, `front/app/process/services/processResourceService.ts`, `front/app/process/services/processService.ts`, `front/app/process/stores/catalogueStore.ts` |
| `app/process` | `core/authorize` | `front/app/process/components/ExternalProcessEditor.vue`, `front/app/process/components/ExternalRunDialog.vue`, `front/app/process/components/NativeActivityDetails.vue`, `front/app/process/components/NativeProcessEditor.vue`, `front/app/process/components/NativeRunPanel.vue`, `front/app/process/components/ProcessSimulationFixtures.vue`, `front/app/process/navigation.ts`, `front/app/process/pages/index.vue` |
| `app/process` | `core/navigation` | `front/app/process/components/ExternalProcessEditor.vue`, `front/app/process/components/NativeProcessEditor.vue`, `front/app/process/navigation.ts`, `front/app/process/pages/index.vue` |
| `app/process` | `core/util` | `front/app/process/components/BpmnCanvas.vue`, `front/app/process/components/ExternalProcessEditor.vue`, `front/app/process/components/ExternalRunDialog.vue`, `front/app/process/components/NativeActivityDetails.vue`, `front/app/process/components/NativeProcessEditor.vue`, `front/app/process/components/NativeRunDialog.vue`, `front/app/process/components/NativeRunPanel.vue`, `front/app/process/components/NativeRunsTable.vue`, `front/app/process/components/ProcessActors.vue`, `front/app/process/components/ProcessCompletionRulesDialog.vue`, `front/app/process/components/ProcessInputEditor.vue`, `front/app/process/components/ProcessPreview.vue`, `front/app/process/components/ProcessRegressionDialog.vue`, `front/app/process/components/ProcessRunDetailContent.vue`, `front/app/process/components/ProcessRunStatusBadge.vue`, `front/app/process/components/ProcessRunVariables.vue`, `front/app/process/components/ProcessRunsPanel.vue`, `front/app/process/components/ProcessSettingsDialog.vue`, `front/app/process/components/ProcessSharingDraft.vue`, `front/app/process/components/ProcessSimulationDialog.vue`, `front/app/process/components/ProcessThumbnail.vue`, `front/app/process/components/ProcessVariableDeclarations.vue`, `front/app/process/components/ProcessVariableHistory.vue`, `front/app/process/composables/useProcessRunHistory.ts`, `front/app/process/contracts.ts`, `front/app/process/index.ts`, `front/app/process/pages/index.vue`, `front/app/process/richContent.ts`, `front/app/process/services/nativeProcessService.ts` |
| `app/process` | `core/websocket` | `front/app/process/components/ExternalRunDialog.vue`, `front/app/process/components/NativeRunPanel.vue`, `front/app/process/components/ProcessRunsPanel.vue`, `front/app/process/composables/useProcessRunRefresh.ts` |
| `app/services` | `app/agent` | `front/app/services/components/ServiceMcpDiagnosticDialog.vue` |
| `app/services` | `core/api` | `front/app/services/components/ServiceGlobalParameters.vue`, `front/app/services/components/ServiceImportDialog.vue`, `front/app/services/components/ServiceMcpDiagnosticDialog.vue`, `front/app/services/components/ServicesList.vue`, `front/app/services/services/serviceApi.ts`, `front/app/services/stores/serviceStore.ts` |
| `app/services` | `core/authorize` | `front/app/services/components/MatrixServiceSetup.vue`, `front/app/services/components/ServiceCatalog.vue`, `front/app/services/components/ServiceGlobalParameters.vue`, `front/app/services/components/ServicesList.vue`, `front/app/services/components/TelegramServiceSetup.vue`, `front/app/services/components/ToolInventory.vue`, `front/app/services/navigation.ts` |
| `app/services` | `core/navigation` | `front/app/services/components/ServiceIcon.vue`, `front/app/services/components/ServiceIdentityIcon.vue`, `front/app/services/navigation.ts` |
| `app/services` | `core/util` | `front/app/services/components/ServiceCard.vue`, `front/app/services/components/ServiceConversationTools.vue`, `front/app/services/components/ServiceGlobalParameters.vue`, `front/app/services/components/ServiceImportDialog.vue`, `front/app/services/components/ServiceMcpDiagnosticDialog.vue`, `front/app/services/components/ServicesList.vue`, `front/app/services/components/ToolInventory.vue`, `front/app/services/components/ToolInventoryTable.vue`, `front/app/services/index.ts`, `front/app/services/stores/serviceStore.ts` |
| `app/share` | `core/util` | `front/app/share/components/OwnerAvatar.vue`, `front/app/share/components/OwnerSelect.vue`, `front/app/share/components/ResourceSharingPanel.vue`, `front/app/share/components/SharingPanel.vue`, `front/app/share/components/SharingRecipients.vue`, `front/app/share/ownerCache.ts`, `front/app/share/ownerGroups.ts`, `front/app/share/panel.ts` |
| `app/skill` | `app/agent` | `front/app/skill/components/PersonalSkillManager.vue`, `front/app/skill/components/SkillAuthorizationManager.vue`, `front/app/skill/components/SkillOwnershipDialog.vue`, `front/app/skill/stores/skillStore.ts` |
| `app/skill` | `core/api` | `front/app/skill/components/PersonalSkillManager.vue`, `front/app/skill/components/SkillOwnershipDialog.vue`, `front/app/skill/pages/index.vue`, `front/app/skill/services/skillService.ts`, `front/app/skill/stores/skillStore.ts` |
| `app/skill` | `core/authorize` | `front/app/skill/components/PersonalSkillManager.vue`, `front/app/skill/components/SkillAuthorizationManager.vue`, `front/app/skill/navigation.ts`, `front/app/skill/pages/index.vue` |
| `app/skill` | `core/navigation` | `front/app/skill/navigation.ts`, `front/app/skill/pages/index.vue` |
| `app/skill` | `core/util` | `front/app/skill/components/PersonalSkillManager.vue`, `front/app/skill/components/SkillPolicyToggle.vue`, `front/app/skill/components/SkillRowMenu.vue`, `front/app/skill/components/SkillViewerDialog.vue`, `front/app/skill/pages/index.vue`, `front/app/skill/stores/skillStore.ts` |
| `app/task` | `app/agent` | `front/app/task/components/ActiveTaskNode.vue`, `front/app/task/components/ActiveTasksPanel.vue`, `front/app/task/components/TaskDetail.vue`, `front/app/task/components/TaskFormDialog.vue`, `front/app/task/services/taskService.ts`, `front/app/task/stores/taskStore.ts`, `front/app/task/types.ts` |
| `app/task` | `app/llm` | `front/app/task/activity.ts`, `front/app/task/components/ExecutionResult.vue`, `front/app/task/components/TaskStartupTiming.vue`, `front/app/task/useTaskActivity.ts` |
| `app/task` | `app/memory` | `front/app/task/components/ExecutionMemoryPanel.vue`, `front/app/task/components/MemoryItemCard.vue` |
| `app/task` | `app/topic` | `front/app/task/components/ActiveTaskNode.vue`, `front/app/task/components/ActiveTasksPanel.vue`, `front/app/task/components/TaskDetail.vue` |
| `app/task` | `core/api` | `front/app/task/components/TaskActivitySummary.vue`, `front/app/task/components/TaskBudget.vue`, `front/app/task/components/TaskCosts.vue`, `front/app/task/components/TaskDetail.vue`, `front/app/task/richContent.ts`, `front/app/task/services/taskService.ts` |
| `app/task` | `core/authorize` | `front/app/task/components/TaskActivitySummary.vue`, `front/app/task/components/TaskDetail.vue`, `front/app/task/components/TaskFormDialog.vue`, `front/app/task/components/TaskRowMenu.vue`, `front/app/task/navigation.ts`, `front/app/task/useTaskActivity.ts` |
| `app/task` | `core/i18n` | `front/app/task/services/taskStatusService.ts` |
| `app/task` | `core/navigation` | `front/app/task/navigation.ts` |
| `app/task` | `core/user` | `front/app/task/components/TaskDetail.vue`, `front/app/task/stores/taskStore.ts` |
| `app/task` | `core/util` | `front/app/task/components/ActiveTaskNode.vue`, `front/app/task/components/ActiveTasksPanel.vue`, `front/app/task/components/DispatchResult.vue`, `front/app/task/components/ExecutionResult.vue`, `front/app/task/components/MemoryItemCard.vue`, `front/app/task/components/PlannerResult.vue`, `front/app/task/components/TaskCosts.vue`, `front/app/task/components/TaskDetail.vue`, `front/app/task/components/TaskFormDialog.vue`, `front/app/task/components/TaskRowMenu.vue`, `front/app/task/index.ts`, `front/app/task/richContent.ts`, `front/app/task/services/taskStatusService.ts`, `front/app/task/useTaskActivity.ts` |
| `app/task` | `core/websocket` | `front/app/task/stores/taskStore.ts`, `front/app/task/useTaskActivity.ts` |
| `app/topic` | `core/api` | `front/app/topic/components/TopicBadge.vue`, `front/app/topic/components/TopicSelect.vue`, `front/app/topic/composables/useTopicRefs.ts`, `front/app/topic/services/topicService.ts` |
| `app/topic` | `core/authorize` | `front/app/topic/components/TopicBadge.vue`, `front/app/topic/components/TopicSelect.vue`, `front/app/topic/navigation.ts`, `front/app/topic/pages/index.vue` |
| `app/topic` | `core/navigation` | `front/app/topic/components/TopicDetail.vue`, `front/app/topic/navigation.ts`, `front/app/topic/pages/index.vue` |
| `app/topic` | `core/util` | `front/app/topic/components/TopicDetail.vue`, `front/app/topic/components/TopicFormDialog.vue`, `front/app/topic/components/TopicParticipants.vue`, `front/app/topic/composables/useTopicRefs.ts`, `front/app/topic/index.ts`, `front/app/topic/pages/index.vue`, `front/app/topic/richContent.ts`, `front/app/topic/services/topicService.ts` |
| `app/voice` | `app/agent` | `front/app/voice/components/VoiceCallHistory.vue`, `front/app/voice/components/VoiceConversationDetail.vue` |
| `app/voice` | `app/lab` | `front/app/voice/components/VoiceConversationDetail.vue` |
| `app/voice` | `app/llm` | `front/app/voice/components/VoiceConversationDetail.vue`, `front/app/voice/services/voiceConversationService.ts`, `front/app/voice/types.ts` |
| `app/voice` | `app/task` | `front/app/voice/components/VoiceConversationDetail.vue`, `front/app/voice/types.ts` |
| `app/voice` | `app/topic` | `front/app/voice/components/VoiceCallHistory.vue`, `front/app/voice/components/VoiceConversationDetail.vue` |
| `app/voice` | `core/api` | `front/app/voice/services/voiceConversationService.ts` |
| `app/voice` | `core/authorize` | `front/app/voice/components/VoiceCallHistory.vue`, `front/app/voice/components/VoiceConversationDetail.vue` |
| `app/voice` | `core/util` | `front/app/voice/components/VoiceCallHistory.vue`, `front/app/voice/components/VoiceConversationDetail.vue`, `front/app/voice/index.ts`, `front/app/voice/richContent.ts` |
| `app/voice` | `core/websocket` | `front/app/voice/components/VoiceCallHistory.vue` |
| `bridge/hermes` | `app/agent` | `front/bridge/hermes/agentTab.ts` |
| `bridge/hermes` | `core/api` | `front/bridge/hermes/services/hermesService.ts`, `front/bridge/hermes/stores/hermesCatalogueStore.ts` |
| `bridge/hermes` | `core/authorize` | `front/bridge/hermes/components/HermesAgentConfiguration.vue` |
| `bridge/hermes` | `core/params` | `front/bridge/hermes/settings.ts` |
| `bridge/hermes` | `core/util` | `front/bridge/hermes/components/HermesAgentConfiguration.vue`, `front/bridge/hermes/stores/hermesCatalogueStore.ts` |
| `bridge/matrix` | `core/params` | `front/bridge/matrix/settings.ts` |
| `bridge/n8n` | `core/api` | `front/bridge/n8n/services/configurationService.ts` |
| `bridge/n8n` | `core/authorize` | `front/bridge/n8n/components/N8nSettingsPanel.vue` |
| `bridge/n8n` | `core/params` | `front/bridge/n8n/components/N8nSettingsPanel.vue`, `front/bridge/n8n/settings.ts` |
| `bridge/n8n` | `core/util` | `front/bridge/n8n/components/N8nSettingsPanel.vue` |
| `bridge/nextcloud` | `core/params` | `front/bridge/nextcloud/settings.ts` |
| `bridge/ollama` | `app/llm` | `front/bridge/ollama/llmProvider.ts` |
| `bridge/one_bot` | `core/params` | `front/bridge/one_bot/settings.ts` |
| `bridge/telegram` | `core/params` | `front/bridge/telegram/settings.ts` |
| `bridge/whatsapp` | `core/params` | `front/bridge/whatsapp/settings.ts` |
| `core/App` | `app/index` | `front/core/App.vue` |
| `core/App` | `core/authorize` | `front/core/App.vue` |
| `core/App` | `core/settings` | `front/core/App.vue` |
| `core/App` | `core/user` | `front/core/App.vue` |
| `core/api` | `core/i18n` | `front/core/api.ts` |
| `core/authorize` | `core/api` | `front/core/authorize/components/RoleManager.vue`, `front/core/authorize/services/authorize.service.ts`, `front/core/authorize/services/privilege.service.ts`, `front/core/authorize/stores/authorizeCatalogueStore.ts`, `front/core/authorize/stores/authorizeStore.ts` |
| `core/authorize` | `core/i18n` | `front/core/authorize/components/UserPreferencesMenu.vue`, `front/core/authorize/pages/profile.vue`, `front/core/authorize/presentation.ts` |
| `core/authorize` | `core/navigation` | `front/core/authorize/pages/profile.vue` |
| `core/authorize` | `core/theme` | `front/core/authorize/components/UserPreferencesMenu.vue`, `front/core/authorize/pages/profile.vue` |
| `core/authorize` | `core/user` | `front/core/authorize/components/AssignmentMenu.vue`, `front/core/authorize/components/UserPreferencesMenu.vue`, `front/core/authorize/pages/profile.vue`, `front/core/authorize/services/authorize.service.ts`, `front/core/authorize/stores/authorizeStore.ts`, `front/core/authorize/stores/privilegeStore.ts` |
| `core/authorize` | `core/util` | `front/core/authorize/components/PrivilegeListManager.vue`, `front/core/authorize/components/RoleManager.vue`, `front/core/authorize/components/UserPreferencesMenu.vue`, `front/core/authorize/index.ts`, `front/core/authorize/pages/profile.vue`, `front/core/authorize/stores/authorizeCatalogueStore.ts` |
| `core/main` | `app/index` | `front/core/main.ts` |
| `core/main` | `app/style` | `front/core/main.ts` |
| `core/main` | `core/App` | `front/core/main.ts` |
| `core/main` | `core/i18n` | `front/core/main.ts` |
| `core/navigation` | `core/authorize` | `front/core/navigation/composables/useNavigation.ts`, `front/core/navigation/index.ts` |
| `core/params` | `core/api` | `front/core/params/components/PreferencesSectionPage.vue`, `front/core/params/services/configurationService.ts`, `front/core/params/services/paramsService.ts`, `front/core/params/stores/paramsStore.ts`, `front/core/params/useSettingDraft.ts` |
| `core/params` | `core/authorize` | `front/core/params/components/BridgeSettingsPanel.vue`, `front/core/params/components/DreamSettingsPanel.vue`, `front/core/params/components/LogCleanupPanel.vue`, `front/core/params/components/MessagingSettingsPanel.vue`, `front/core/params/components/PreferencesSectionPage.vue`, `front/core/params/components/PromptSettingEditor.vue`, `front/core/params/components/SettingFieldControl.vue`, `front/core/params/components/SettingsFields.vue`, `front/core/params/pages/harnesses/[provider].vue` |
| `core/params` | `core/navigation` | `front/core/params/components/PreferencesMenuGrid.vue`, `front/core/params/components/PreferencesSectionPage.vue`, `front/core/params/navigation.ts`, `front/core/params/pages/index.vue` |
| `core/params` | `core/util` | `front/core/params/components/MessagingSettingsPanel.vue`, `front/core/params/components/PreferencesMenuGrid.vue`, `front/core/params/components/PreferencesSectionPage.vue`, `front/core/params/components/PromptSettingEditor.vue`, `front/core/params/components/SettingFieldControl.vue`, `front/core/params/pages/harnesses/[provider].vue`, `front/core/params/pages/index.vue`, `front/core/params/settingsTypes.ts`, `front/core/params/stores/paramsStore.ts` |
| `core/team` | `core/api` | `front/core/team/components/TeamEditor.vue`, `front/core/team/services/teamService.ts`, `front/core/team/stores/teamStore.ts` |
| `core/team` | `core/authorize` | `front/core/team/components/TeamEditor.vue`, `front/core/team/components/TeamManager.vue`, `front/core/team/components/TeamMembersDialog.vue` |
| `core/team` | `core/user` | `front/core/team/components/TeamEditor.vue`, `front/core/team/components/TeamHumanSummary.vue`, `front/core/team/userTeams.ts` |
| `core/team` | `core/util` | `front/core/team/components/TeamEditor.vue`, `front/core/team/components/TeamManager.vue`, `front/core/team/components/TeamMembersDialog.vue`, `front/core/team/services/teamService.ts`, `front/core/team/stores/teamStore.ts` |
| `core/user` | `core/api` | `front/core/user/components/UserManager.vue`, `front/core/user/pages/invitation.vue`, `front/core/user/services/authService.ts`, `front/core/user/services/helpService.ts`, `front/core/user/services/tokenService.ts`, `front/core/user/services/userService.ts`, `front/core/user/stores/authStore.ts`, `front/core/user/stores/helpStore.ts` |
| `core/user` | `core/authorize` | `front/core/user/access.ts`, `front/core/user/components/UserAdminAccess.vue`, `front/core/user/components/UserAdminForm.vue`, `front/core/user/components/UserManager.vue`, `front/core/user/components/UserMenu.vue`, `front/core/user/navigation.ts`, `front/core/user/pages/users.vue` |
| `core/user` | `core/i18n` | `front/core/user/stores/authStore.ts`, `front/core/user/stores/tokenStore.ts` |
| `core/user` | `core/navigation` | `front/core/user/navigation.ts`, `front/core/user/pages/tokens.vue`, `front/core/user/pages/users.vue` |
| `core/user` | `core/settings` | `front/core/user/pages/login.vue`, `front/core/user/pages/register.vue` |
| `core/user` | `core/util` | `front/core/user/components/AccountDeletionCard.vue`, `front/core/user/components/UserAdminAccess.vue`, `front/core/user/components/UserAdminForm.vue`, `front/core/user/components/UserAvatar.vue`, `front/core/user/components/UserManager.vue`, `front/core/user/components/UserMenu.vue`, `front/core/user/contextHelp.ts`, `front/core/user/index.ts`, `front/core/user/pages/tokens.vue`, `front/core/user/pages/users.vue`, `front/core/user/services/authService.ts`, `front/core/user/signedInAvatar.ts`, `front/core/user/stores/tokenStore.ts` |
| `core/util` | `core/api` | `front/core/util/components/ActionContextMenu.vue`, `front/core/util/components/RenameFileButton.vue`, `front/core/util/components/ResourceAttachments.vue`, `front/core/util/sessionResources.ts`, `front/core/util/sessionStore.ts` |
| `core/websocket` | `core/api` | `front/core/websocket.ts` |

## Métriques de couplage des domaines backend

> Ces métriques portent sur les arêtes entre modules `app.*` et `bridge.*`.
> Le manifeste et la baseline d’architecture déterminent les régressions admises.

### Fan-out

| Module | Nombre | Dépendances |
|---|---:|---|
| `app.file_share` | 15 | `app.agent`, `app.connection`, `app.console`, `app.conversation`, `app.document`, `app.documentation`, `app.goal`, `app.image`, `app.memory`, `app.messenger`, `app.process`, `app.services`, `app.skill`, `app.task`, `bridge.affine` |
| `app.lab` | 15 | `app.agent`, `app.connection`, `app.conversation`, `app.dataset`, `app.dream`, `app.goal`, `app.llm`, `app.memory`, `app.messenger`, `app.process`, `app.services`, `app.skill`, `app.task`, `app.topic`, `app.voice` |
| `app.dream` | 14 | `app.agent`, `app.connection`, `app.contact`, `app.conversation`, `app.dataset`, `app.document`, `app.goal`, `app.llm`, `app.memory`, `app.messenger`, `app.process`, `app.task`, `app.topic`, `app.voice` |
| `bridge.hermes` | 12 | `app.agent`, `app.connection`, `app.file_share`, `app.harnesses`, `app.llm`, `app.mcp`, `app.memory`, `app.messenger`, `app.process`, `app.services`, `app.skill`, `bridge.harness` |
| `app.topic` | 11 | `app.agent`, `app.connection`, `app.conversation`, `app.dataset`, `app.document`, `app.llm`, `app.memory`, `app.messenger`, `app.process`, `app.services`, `app.task` |
| `app.chat` | 10 | `app.agent`, `app.browser`, `app.code`, `app.conversation`, `app.document`, `app.file_share`, `app.messenger`, `app.services`, `app.topic`, `app.voice` |
| `app.document` | 10 | `app.agent`, `app.conversation`, `app.file_share`, `app.goal`, `app.llm`, `app.memory`, `app.process`, `app.services`, `app.share`, `app.task` |
| `app.memory` | 10 | `app.agent`, `app.conversation`, `app.document`, `app.goal`, `app.llm`, `app.process`, `app.services`, `app.task`, `app.topic`, `app.voice` |
| `app.process` | 10 | `app.agent`, `app.console`, `app.dataset`, `app.document`, `app.file_share`, `app.llm`, `app.memory`, `app.services`, `app.share`, `app.task` |
| `app.conversation` | 9 | `app.agent`, `app.code`, `app.connection`, `app.file_share`, `app.llm`, `app.messenger`, `app.process`, `app.services`, `app.task` |
| `app.harness` | 9 | `app.agent`, `app.console`, `app.conversation`, `app.file_share`, `app.llm`, `app.messenger`, `app.process`, `app.services`, `app.skill` |
| `app.llm` | 9 | `app.agent`, `app.connection`, `app.conversation`, `app.file_share`, `app.mcp`, `app.messenger`, `app.process`, `app.services`, `app.task` |
| `app.services` | 9 | `app.agent`, `app.connection`, `app.console`, `app.documentation`, `app.file_share`, `app.llm`, `app.messenger`, `app.task`, `app.util` |
| `app.voice` | 9 | `app.agent`, `app.connection`, `app.conversation`, `app.llm`, `app.memory`, `app.messenger`, `app.process`, `app.services`, `app.task` |
| `app.agent` | 8 | `app.file_share`, `app.image`, `app.llm`, `app.messenger`, `app.process`, `app.services`, `app.share`, `app.skill` |
| `app.messenger` | 8 | `app.agent`, `app.connection`, `app.conversation`, `app.file_share`, `app.llm`, `app.memory`, `app.services`, `app.task` |
| `app.calendar` | 7 | `app.agent`, `app.connection`, `app.contact`, `app.file_share`, `app.memory`, `app.process`, `app.services` |
| `app.contact` | 7 | `app.agent`, `app.conversation`, `app.llm`, `app.memory`, `app.messenger`, `app.services`, `app.task` |
| `app.goal` | 7 | `app.agent`, `app.connection`, `app.llm`, `app.messenger`, `app.process`, `app.services`, `app.task` |
| `app.onboarding` | 7 | `app.agent`, `app.connection`, `app.llm`, `app.messenger`, `app.process`, `app.services`, `app.skill` |
| `app.audio` | 6 | `app.file_share`, `app.llm`, `app.messenger`, `app.services`, `app.task`, `bridge.youtube` |
| `bridge.codex` | 6 | `app.agent`, `app.harnesses`, `app.llm`, `app.mcp`, `app.skill`, `bridge.harness` |
| `bridge.deepseek_harness` | 6 | `app.agent`, `app.harnesses`, `app.llm`, `app.mcp`, `app.skill`, `bridge.harness` |
| `bridge.mail` | 6 | `app.agent`, `app.connection`, `app.contact`, `app.file_share`, `app.messenger`, `app.services` |
| `bridge.nextcloud` | 6 | `app.agent`, `app.connection`, `app.file_share`, `app.messenger`, `app.services`, `app.voice` |
| `app.multimedia` | 5 | `app.agent`, `app.audio`, `app.file_share`, `app.llm`, `app.services` |
| `app.task` | 5 | `app.agent`, `app.goal`, `app.llm`, `app.messenger`, `app.services` |
| `bridge.matrix` | 5 | `app.agent`, `app.connection`, `app.messenger`, `app.services`, `app.voice` |
| `app.browser` | 4 | `app.connection`, `app.file_share`, `app.messenger`, `app.services` |
| `app.console` | 4 | `app.agent`, `app.connection`, `app.file_share`, `app.services` |
| `app.webhook` | 4 | `app.agent`, `app.connection`, `app.services`, `app.task` |
| `bridge.claude_agent` | 4 | `app.agent`, `app.harnesses`, `app.mcp`, `bridge.harness` |
| `bridge.code_server` | 4 | `app.agent`, `app.code`, `app.console`, `app.file_share` |
| `app.dashboard` | 3 | `app.agent`, `app.llm`, `app.task` |
| `app.image` | 3 | `app.file_share`, `app.llm`, `app.services` |
| `app.skill` | 3 | `app.agent`, `app.connection`, `app.services` |
| `bridge.whatsapp` | 3 | `app.connection`, `app.messenger`, `app.services` |
| `app.connection` | 2 | `app.agent`, `app.services` |
| `app.harnesses` | 2 | `app.agent`, `app.services` |
| `app.mcp` | 2 | `app.agent`, `app.services` |
| `bridge.calendar` | 2 | `app.calendar`, `app.file_share` |
| `bridge.one_bot` | 2 | `app.connection`, `app.messenger` |
| `app.dataset` | 1 | `app.document` |
| `app.incident` | 1 | `app.services` |
| `app.plugin` | 1 | `app.services` |
| `bridge.anthropic` | 1 | `app.llm` |
| `bridge.azure_speech` | 1 | `app.llm` |
| `bridge.byteplus` | 1 | `app.llm` |
| `bridge.cerebras` | 1 | `app.llm` |
| `bridge.cohere` | 1 | `app.llm` |
| `bridge.deepseek` | 1 | `app.llm` |
| `bridge.elevenlabs` | 1 | `app.llm` |
| `bridge.fireworks` | 1 | `app.llm` |
| `bridge.google` | 1 | `app.llm` |
| `bridge.groq` | 1 | `app.llm` |
| `bridge.huggingface` | 1 | `app.llm` |
| `bridge.mammouth` | 1 | `app.llm` |
| `bridge.mistral` | 1 | `app.llm` |
| `bridge.models_dev` | 1 | `app.llm` |
| `bridge.n8n` | 1 | `app.process` |
| `bridge.nvidia` | 1 | `app.llm` |
| `bridge.ollama` | 1 | `app.llm` |
| `bridge.openai` | 1 | `app.llm` |
| `bridge.openrouter` | 1 | `app.llm` |
| `bridge.perplexity` | 1 | `app.llm` |
| `bridge.samba` | 1 | `app.file_share` |
| `bridge.sunoapi` | 1 | `app.llm` |
| `bridge.telegram` | 1 | `app.messenger` |
| `bridge.together` | 1 | `app.llm` |
| `bridge.xai` | 1 | `app.llm` |

### Fan-in

| Module | Nombre | Dépendants |
|---|---:|---|
| `app.llm` | 45 | `app.agent`, `app.audio`, `app.contact`, `app.conversation`, `app.dashboard`, `app.document`, `app.dream`, `app.goal`, `app.harness`, `app.image`, `app.lab`, `app.memory`, `app.messenger`, `app.multimedia`, `app.onboarding`, `app.process`, `app.services`, `app.task`, `app.topic`, `app.voice`, `bridge.anthropic`, `bridge.azure_speech`, `bridge.byteplus`, `bridge.cerebras`, `bridge.codex`, `bridge.cohere`, `bridge.deepseek`, `bridge.deepseek_harness`, `bridge.elevenlabs`, `bridge.fireworks`, `bridge.google`, `bridge.groq`, `bridge.hermes`, `bridge.huggingface`, `bridge.mammouth`, `bridge.mistral`, `bridge.models_dev`, `bridge.nvidia`, `bridge.ollama`, `bridge.openai`, `bridge.openrouter`, `bridge.perplexity`, `bridge.sunoapi`, `bridge.together`, `bridge.xai` |
| `app.agent` | 35 | `app.calendar`, `app.chat`, `app.connection`, `app.console`, `app.contact`, `app.conversation`, `app.dashboard`, `app.document`, `app.dream`, `app.file_share`, `app.goal`, `app.harness`, `app.harnesses`, `app.lab`, `app.llm`, `app.mcp`, `app.memory`, `app.messenger`, `app.multimedia`, `app.onboarding`, `app.process`, `app.services`, `app.skill`, `app.task`, `app.topic`, `app.voice`, `app.webhook`, `bridge.claude_agent`, `bridge.code_server`, `bridge.codex`, `bridge.deepseek_harness`, `bridge.hermes`, `bridge.mail`, `bridge.matrix`, `bridge.nextcloud` |
| `app.services` | 35 | `app.agent`, `app.audio`, `app.browser`, `app.calendar`, `app.chat`, `app.connection`, `app.console`, `app.contact`, `app.conversation`, `app.document`, `app.file_share`, `app.goal`, `app.harness`, `app.harnesses`, `app.image`, `app.incident`, `app.lab`, `app.llm`, `app.mcp`, `app.memory`, `app.messenger`, `app.multimedia`, `app.onboarding`, `app.plugin`, `app.process`, `app.skill`, `app.task`, `app.topic`, `app.voice`, `app.webhook`, `bridge.hermes`, `bridge.mail`, `bridge.matrix`, `bridge.nextcloud`, `bridge.whatsapp` |
| `app.messenger` | 24 | `app.agent`, `app.audio`, `app.browser`, `app.chat`, `app.contact`, `app.conversation`, `app.dream`, `app.file_share`, `app.goal`, `app.harness`, `app.lab`, `app.llm`, `app.onboarding`, `app.services`, `app.task`, `app.topic`, `app.voice`, `bridge.hermes`, `bridge.mail`, `bridge.matrix`, `bridge.nextcloud`, `bridge.one_bot`, `bridge.telegram`, `bridge.whatsapp` |
| `app.connection` | 22 | `app.browser`, `app.calendar`, `app.console`, `app.conversation`, `app.dream`, `app.file_share`, `app.goal`, `app.lab`, `app.llm`, `app.messenger`, `app.onboarding`, `app.services`, `app.skill`, `app.topic`, `app.voice`, `app.webhook`, `bridge.hermes`, `bridge.mail`, `bridge.matrix`, `bridge.nextcloud`, `bridge.one_bot`, `bridge.whatsapp` |
| `app.file_share` | 21 | `app.agent`, `app.audio`, `app.browser`, `app.calendar`, `app.chat`, `app.console`, `app.conversation`, `app.document`, `app.harness`, `app.image`, `app.llm`, `app.messenger`, `app.multimedia`, `app.process`, `app.services`, `bridge.calendar`, `bridge.code_server`, `bridge.hermes`, `bridge.mail`, `bridge.nextcloud`, `bridge.samba` |
| `app.task` | 17 | `app.audio`, `app.contact`, `app.conversation`, `app.dashboard`, `app.document`, `app.dream`, `app.file_share`, `app.goal`, `app.lab`, `app.llm`, `app.memory`, `app.messenger`, `app.process`, `app.services`, `app.topic`, `app.voice`, `app.webhook` |
| `app.process` | 16 | `app.agent`, `app.calendar`, `app.conversation`, `app.document`, `app.dream`, `app.file_share`, `app.goal`, `app.harness`, `app.lab`, `app.llm`, `app.memory`, `app.onboarding`, `app.topic`, `app.voice`, `bridge.hermes`, `bridge.n8n` |
| `app.conversation` | 12 | `app.chat`, `app.contact`, `app.document`, `app.dream`, `app.file_share`, `app.harness`, `app.lab`, `app.llm`, `app.memory`, `app.messenger`, `app.topic`, `app.voice` |
| `app.memory` | 11 | `app.calendar`, `app.contact`, `app.document`, `app.dream`, `app.file_share`, `app.lab`, `app.messenger`, `app.process`, `app.topic`, `app.voice`, `bridge.hermes` |
| `app.skill` | 8 | `app.agent`, `app.file_share`, `app.harness`, `app.lab`, `app.onboarding`, `bridge.codex`, `bridge.deepseek_harness`, `bridge.hermes` |
| `app.document` | 7 | `app.chat`, `app.dataset`, `app.dream`, `app.file_share`, `app.memory`, `app.process`, `app.topic` |
| `app.goal` | 6 | `app.document`, `app.dream`, `app.file_share`, `app.lab`, `app.memory`, `app.task` |
| `app.voice` | 6 | `app.chat`, `app.dream`, `app.lab`, `app.memory`, `bridge.matrix`, `bridge.nextcloud` |
| `app.console` | 5 | `app.file_share`, `app.harness`, `app.process`, `app.services`, `bridge.code_server` |
| `app.mcp` | 5 | `app.llm`, `bridge.claude_agent`, `bridge.codex`, `bridge.deepseek_harness`, `bridge.hermes` |
| `app.dataset` | 4 | `app.dream`, `app.lab`, `app.process`, `app.topic` |
| `app.harnesses` | 4 | `bridge.claude_agent`, `bridge.codex`, `bridge.deepseek_harness`, `bridge.hermes` |
| `app.topic` | 4 | `app.chat`, `app.dream`, `app.lab`, `app.memory` |
| `bridge.harness` | 4 | `bridge.claude_agent`, `bridge.codex`, `bridge.deepseek_harness`, `bridge.hermes` |
| `app.code` | 3 | `app.chat`, `app.conversation`, `bridge.code_server` |
| `app.contact` | 3 | `app.calendar`, `app.dream`, `bridge.mail` |
| `app.share` | 3 | `app.agent`, `app.document`, `app.process` |
| `app.documentation` | 2 | `app.file_share`, `app.services` |
| `app.image` | 2 | `app.agent`, `app.file_share` |
| `app.audio` | 1 | `app.multimedia` |
| `app.browser` | 1 | `app.chat` |
| `app.calendar` | 1 | `bridge.calendar` |
| `app.dream` | 1 | `app.lab` |
| `app.util` | 1 | `app.services` |
| `bridge.affine` | 1 | `app.file_share` |
| `bridge.youtube` | 1 | `app.audio` |

### Cycles directs

- `app.agent` ↔ `app.file_share`
- `app.agent` ↔ `app.llm`
- `app.agent` ↔ `app.messenger`
- `app.agent` ↔ `app.process`
- `app.agent` ↔ `app.services`
- `app.agent` ↔ `app.skill`
- `app.connection` ↔ `app.services`
- `app.console` ↔ `app.file_share`
- `app.console` ↔ `app.services`
- `app.conversation` ↔ `app.file_share`
- `app.conversation` ↔ `app.llm`
- `app.conversation` ↔ `app.messenger`
- `app.document` ↔ `app.file_share`
- `app.document` ↔ `app.memory`
- `app.document` ↔ `app.process`
- `app.file_share` ↔ `app.image`
- `app.file_share` ↔ `app.messenger`
- `app.file_share` ↔ `app.process`
- `app.file_share` ↔ `app.services`
- `app.goal` ↔ `app.task`
- `app.llm` ↔ `app.messenger`
- `app.llm` ↔ `app.process`
- `app.llm` ↔ `app.services`
- `app.llm` ↔ `app.task`
- `app.memory` ↔ `app.process`
- `app.memory` ↔ `app.topic`
- `app.memory` ↔ `app.voice`
- `app.messenger` ↔ `app.services`
- `app.messenger` ↔ `app.task`
- `app.services` ↔ `app.task`

### Composantes fortement connexes

- `app.agent`, `app.connection`, `app.console`, `app.conversation`, `app.dataset`, `app.document`, `app.file_share`, `app.goal`, `app.image`, `app.llm`, `app.mcp`, `app.memory`, `app.messenger`, `app.process`, `app.services`, `app.skill`, `app.task`, `app.topic`, `app.voice`

## Métriques de couplage des domaines frontend

> Ces métriques portent sur les imports entre modules `app/*` et `bridge/*`.

### Fan-out frontend

| Module | Nombre | Dépendances |
|---|---:|---|
| `app/index` | 10 | `app/agent`, `app/connection`, `app/conversation`, `app/harnesses`, `app/llm`, `app/onboarding`, `app/process`, `app/services`, `app/task`, `app/voice` |
| `app/conversation` | 5 | `app/agent`, `app/lab`, `app/llm`, `app/task`, `app/topic` |
| `app/voice` | 5 | `app/agent`, `app/lab`, `app/llm`, `app/task`, `app/topic` |
| `app/chat` | 4 | `app/agent`, `app/conversation`, `app/task`, `app/topic` |
| `app/connection` | 4 | `app/agent`, `app/calendar`, `app/console`, `app/services` |
| `app/process` | 4 | `app/agent`, `app/dataset`, `app/share`, `app/task` |
| `app/task` | 4 | `app/agent`, `app/llm`, `app/memory`, `app/topic` |
| `app/calendar` | 3 | `app/agent`, `app/goal`, `app/memory` |
| `app/document` | 3 | `app/agent`, `app/share`, `app/topic` |
| `app/memory` | 3 | `app/agent`, `app/document`, `app/share` |
| `app/browser` | 1 | `app/connection` |
| `app/dataset` | 1 | `app/share` |
| `app/dream` | 1 | `app/llm` |
| `app/file_share` | 1 | `app/agent` |
| `app/goal` | 1 | `app/agent` |
| `app/lab` | 1 | `app/task` |
| `app/llm` | 1 | `app/agent` |
| `app/services` | 1 | `app/agent` |
| `app/skill` | 1 | `app/agent` |
| `bridge/hermes` | 1 | `app/agent` |
| `bridge/ollama` | 1 | `app/llm` |

### Fan-in frontend

| Module | Nombre | Dépendants |
|---|---:|---|
| `app/agent` | 16 | `app/calendar`, `app/chat`, `app/connection`, `app/conversation`, `app/document`, `app/file_share`, `app/goal`, `app/index`, `app/llm`, `app/memory`, `app/process`, `app/services`, `app/skill`, `app/task`, `app/voice`, `bridge/hermes` |
| `app/llm` | 6 | `app/conversation`, `app/dream`, `app/index`, `app/task`, `app/voice`, `bridge/ollama` |
| `app/task` | 6 | `app/chat`, `app/conversation`, `app/index`, `app/lab`, `app/process`, `app/voice` |
| `app/topic` | 5 | `app/chat`, `app/conversation`, `app/document`, `app/task`, `app/voice` |
| `app/share` | 4 | `app/dataset`, `app/document`, `app/memory`, `app/process` |
| `app/connection` | 2 | `app/browser`, `app/index` |
| `app/conversation` | 2 | `app/chat`, `app/index` |
| `app/lab` | 2 | `app/conversation`, `app/voice` |
| `app/memory` | 2 | `app/calendar`, `app/task` |
| `app/services` | 2 | `app/connection`, `app/index` |
| `app/calendar` | 1 | `app/connection` |
| `app/console` | 1 | `app/connection` |
| `app/dataset` | 1 | `app/process` |
| `app/document` | 1 | `app/memory` |
| `app/goal` | 1 | `app/calendar` |
| `app/harnesses` | 1 | `app/index` |
| `app/onboarding` | 1 | `app/index` |
| `app/process` | 1 | `app/index` |
| `app/voice` | 1 | `app/index` |

### Cycles directs frontend

Aucun cycle direct détecté.

### Composantes fortement connexes frontend

Aucune composante cyclique détectée.

## Routes backend déclarées

> Les préfixes ajoutés lors de l’agrégation de routers ne peuvent pas tous être
> reconstruits statiquement ; `declared_path` décrit le préfixe local détecté.

| Méthode | Chemin déclaré | Module | Handler | RBAC local | Source |
|---|---|---|---|---:|---|
| GET | `/action-authorizations` | `app.services` | `list_requests` | oui | `back/app/services/authorization_router.py:42` |
| GET | `/action-authorizations/runtime-permissions` | `app.services` | `list_runtime_permissions` | oui | `back/app/services/authorization_router.py:75` |
| DELETE | `/action-authorizations/runtime-permissions/{identifier}` | `app.services` | `delete_runtime_permission` | oui | `back/app/services/authorization_router.py:84` |
| GET | `/action-authorizations/runtime-policies` | `app.services` | `read_runtime_policies` | oui | `back/app/services/authorization_router.py:94` |
| PUT | `/action-authorizations/runtime-policies` | `app.services` | `update_runtime_policy` | oui | `back/app/services/authorization_router.py:111` |
| GET | `/action-authorizations/{identifier}` | `app.services` | `get_request` | oui | `back/app/services/authorization_router.py:131` |
| POST | `/action-authorizations/{identifier}/answer` | `app.services` | `answer_request` | oui | `back/app/services/authorization_router.py:165` |
| POST | `/action-authorizations/{identifier}/cancel` | `app.services` | `cancel_request` | oui | `back/app/services/authorization_router.py:177` |
| POST | `/agent/openai/chat/completions` | `app.agent` | `agent_chat_completions` | oui | `back/app/agent/openai_router.py:77` |
| GET | `/agent/openai/models` | `app.agent` | `get_agent_models` | oui | `back/app/agent/openai_router.py:66` |
| GET | `/agents` | `app.agent` | `read_agents` | oui | `back/app/agent/router.py:206` |
| POST | `/agents` | `app.agent` | `create_agent` | oui | `back/app/agent/router.py:273` |
| GET | `/agents/avatar-generation` | `app.agent` | `read_avatar_generation_availability` | oui | `back/app/agent/router.py:251` |
| GET | `/agents/drivers` | `app.agent` | `read_executor_drivers` | oui | `back/app/agent/router.py:174` |
| GET | `/agents/groups` | `app.agent` | `read_groups` | oui | `back/app/agent/router.py:117` |
| POST | `/agents/groups` | `app.agent` | `create_group` | oui | `back/app/agent/router.py:137` |
| DELETE | `/agents/groups/{id}` | `app.agent` | `delete_group` | oui | `back/app/agent/router.py:159` |
| GET | `/agents/groups/{id}` | `app.agent` | `read_group` | oui | `back/app/agent/router.py:126` |
| PUT | `/agents/groups/{id}` | `app.agent` | `update_group` | oui | `back/app/agent/router.py:146` |
| GET | `/agents/managers` | `app.agent` | `read_agent_managers` | oui | `back/app/agent/router.py:228` |
| GET | `/agents/selection` | `app.agent` | `read_agent_selection` | oui | `back/app/agent/router.py:49` |
| GET | `/agents/teams/agents` | `app.agent` | `agents` | oui | `back/app/agent/team_router.py:16` |
| PUT | `/agents/teams/{team_id}/members/{agent_id}` | `app.agent` | `update_membership` | oui | `back/app/agent/team_router.py:23` |
| GET | `/agents/titles` | `app.agent` | `read_titles` | oui | `back/app/agent/router.py:60` |
| POST | `/agents/titles` | `app.agent` | `create_title` | oui | `back/app/agent/router.py:80` |
| DELETE | `/agents/titles/{id}` | `app.agent` | `delete_title` | oui | `back/app/agent/router.py:102` |
| GET | `/agents/titles/{id}` | `app.agent` | `read_title` | oui | `back/app/agent/router.py:69` |
| PUT | `/agents/titles/{id}` | `app.agent` | `update_title` | oui | `back/app/agent/router.py:89` |
| GET | `/agents/{agent_id}/mcp-tokens` | `app.mcp` | `list_agent_mcp_tokens` | oui | `back/app/mcp/router.py:70` |
| POST | `/agents/{agent_id}/mcp-tokens` | `app.mcp` | `create_agent_mcp_token` | oui | `back/app/mcp/router.py:92` |
| DELETE | `/agents/{agent_id}/mcp-tokens/{token_id}` | `app.mcp` | `delete_agent_mcp_token` | oui | `back/app/mcp/router.py:146` |
| PUT | `/agents/{agent_id}/mcp-tokens/{token_id}` | `app.mcp` | `update_agent_mcp_token` | oui | `back/app/mcp/router.py:120` |
| DELETE | `/agents/{id}` | `app.agent` | `delete_agent` | oui | `back/app/agent/router.py:328` |
| GET | `/agents/{id}` | `app.agent` | `read_agent` | oui | `back/app/agent/router.py:259` |
| PUT | `/agents/{id}` | `app.agent` | `update_agent` | oui | `back/app/agent/router.py:301` |
| DELETE | `/agents/{id}/avatar` | `app.agent` | `delete_avatar` | oui | `back/app/agent/router.py:440` |
| GET | `/agents/{id}/avatar` | `app.agent` | `download_avatar` | oui | `back/app/agent/router.py:406` |
| POST | `/agents/{id}/avatar` | `app.agent` | `upload_avatar` | oui | `back/app/agent/router.py:368` |
| POST | `/agents/{id}/avatar/generate` | `app.agent` | `generate_agent_avatar` | oui | `back/app/agent/router.py:342` |
| GET | `/api/docs` | `core.api` | `public_swagger_ui_html` | non | `back/core/api.py:239` |
| GET | `/api/health` | `core.api` | `health_check` | non | `back/core/api.py:270` |
| GET | `/api/health/live` | `core.api` | `liveness_check` | non | `back/core/api.py:275` |
| GET | `/api/health/ready` | `core.api` | `readiness_check` | non | `back/core/api.py:281` |
| GET | `/api/openapi.json` | `core.api` | `get_public_openapi_endpoint` | non | `back/core/api.py:233` |
| GET | `/auth/avatars/{avatar_key}` | `core.user` | `read_user_avatar` | non | `back/core/user/router.py:420` |
| POST | `/auth/invitations/accept` | `core.user` | `accept_user_invitation` | non | `back/core/user/router.py:652` |
| POST | `/auth/keep-alive` | `core.user` | `keep_alive` | oui | `back/core/user/router.py:393` |
| POST | `/auth/login` | `core.user` | `login` | non | `back/core/user/router.py:217` |
| POST | `/auth/login-json` | `core.user` | `login_json` | non | `back/core/user/router.py:241` |
| POST | `/auth/logout` | `core.user` | `logout` | non | `back/core/user/router.py:334` |
| DELETE | `/auth/me` | `core.user` | `delete_user_me` | oui | `back/core/user/router.py:486` |
| GET | `/auth/me` | `core.user` | `read_users_me` | oui | `back/core/user/router.py:412` |
| PUT | `/auth/me` | `core.user` | `update_user_me` | oui | `back/core/user/router.py:530` |
| DELETE | `/auth/me/avatar` | `core.user` | `delete_user_avatar` | oui | `back/core/user/router.py:474` |
| POST | `/auth/me/avatar` | `core.user` | `upload_user_avatar` | oui | `back/core/user/router.py:437` |
| GET | `/auth/me/help-dismissals` | `core.user` | `list_help_dismissals` | oui | `back/core/user/router.py:506` |
| PUT | `/auth/me/help-dismissals/{help_key}` | `core.user` | `dismiss_help` | oui | `back/core/user/router.py:519` |
| GET | `/auth/me/tokens` | `core.user` | `list_my_tokens` | oui | `back/core/user/router.py:714` |
| POST | `/auth/me/tokens` | `core.user` | `create_my_token` | oui | `back/core/user/router.py:730` |
| DELETE | `/auth/me/tokens/{token_id}` | `core.user` | `delete_my_token` | oui | `back/core/user/router.py:773` |
| PUT | `/auth/me/tokens/{token_id}` | `core.user` | `update_my_token` | oui | `back/core/user/router.py:751` |
| POST | `/auth/mfa/confirm` | `core.user` | `confirm_mfa` | oui | `back/core/user/router.py:295` |
| POST | `/auth/mfa/disable` | `core.user` | `disable_mfa` | oui | `back/core/user/router.py:308` |
| POST | `/auth/mfa/recovery-codes` | `core.user` | `regenerate_mfa_recovery_codes` | oui | `back/core/user/router.py:321` |
| POST | `/auth/mfa/setup` | `core.user` | `setup_mfa` | oui | `back/core/user/router.py:283` |
| GET | `/auth/mfa/status` | `core.user` | `read_mfa_status` | oui | `back/core/user/router.py:270` |
| POST | `/auth/platform-smtp/test` | `core.user` | `send_platform_smtp_test` | oui | `back/core/user/router.py:659` |
| POST | `/auth/refresh` | `core.user` | `refresh_session` | non | `back/core/user/router.py:352` |
| POST | `/auth/register` | `core.user` | `register` | non | `back/core/user/router.py:142` |
| GET | `/auth/registration-status` | `core.user` | `registration_status` | non | `back/core/user/router.py:130` |
| GET | `/auth/users` | `core.user` | `list_users` | oui | `back/core/user/router.py:560` |
| POST | `/auth/users` | `core.user` | `create_user_endpoint` | oui | `back/core/user/router.py:597` |
| DELETE | `/auth/users/{user_id}` | `core.user` | `delete_user_endpoint` | oui | `back/core/user/router.py:698` |
| GET | `/auth/users/{user_id}` | `core.user` | `read_user` | oui | `back/core/user/router.py:672` |
| PUT | `/auth/users/{user_id}` | `core.user` | `update_user_endpoint` | oui | `back/core/user/router.py:681` |
| POST | `/auth/users/{user_id}/invitation` | `core.user` | `resend_user_invitation` | oui | `back/core/user/router.py:638` |
| GET | `/authorize/assignment-user-options` | `core.authorize` | `assignment_user_options` | oui | `back/core/authorize/router.py:127` |
| GET | `/authorize/assignments` | `core.authorize` | `list_assignments` | oui | `back/core/authorize/router.py:273` |
| POST | `/authorize/assignments` | `core.authorize` | `create_assignment` | oui | `back/core/authorize/router.py:325` |
| DELETE | `/authorize/assignments/{id}` | `core.authorize` | `delete_assignment` | oui | `back/core/authorize/router.py:351` |
| PUT | `/authorize/assignments/{id}/default` | `core.authorize` | `set_default_assignment` | oui | `back/core/authorize/router.py:411` |
| GET | `/authorize/my-privileges` | `core.authorize` | `get_my_privileges` | oui | `back/core/authorize/router.py:68` |
| GET | `/authorize/privilege-lists` | `core.authorize` | `list_privilege_lists` | oui | `back/core/authorize/router.py:448` |
| POST | `/authorize/privilege-lists` | `core.authorize` | `create_privilege_list` | oui | `back/core/authorize/router.py:459` |
| DELETE | `/authorize/privilege-lists/{id}` | `core.authorize` | `delete_privilege_list` | oui | `back/core/authorize/router.py:507` |
| PUT | `/authorize/privilege-lists/{id}` | `core.authorize` | `update_privilege_list` | oui | `back/core/authorize/router.py:484` |
| DELETE | `/authorize/privilege-lists/{id}/privileges` | `core.authorize` | `remove_privileges_from_list` | oui | `back/core/authorize/router.py:559` |
| POST | `/authorize/privilege-lists/{id}/privileges` | `core.authorize` | `add_privileges_to_list` | oui | `back/core/authorize/router.py:528` |
| GET | `/authorize/privileges` | `core.authorize` | `list_privileges` | oui | `back/core/authorize/router.py:61` |
| POST | `/authorize/privileges` | `core.authorize` | `create_privilege` | oui | `back/core/authorize/router.py:79` |
| DELETE | `/authorize/privileges/{id}` | `core.authorize` | `delete_privilege` | oui | `back/core/authorize/router.py:97` |
| GET | `/authorize/role-options` | `core.authorize` | `assignment_role_options` | oui | `back/core/authorize/router.py:121` |
| GET | `/authorize/roles` | `core.authorize` | `list_roles` | oui | `back/core/authorize/router.py:135` |
| POST | `/authorize/roles` | `core.authorize` | `create_role` | oui | `back/core/authorize/router.py:154` |
| DELETE | `/authorize/roles/{id}` | `core.authorize` | `delete_role` | oui | `back/core/authorize/router.py:195` |
| GET | `/authorize/roles/{id}` | `core.authorize` | `get_role` | oui | `back/core/authorize/router.py:142` |
| PUT | `/authorize/roles/{id}` | `core.authorize` | `update_role` | oui | `back/core/authorize/router.py:172` |
| DELETE | `/authorize/roles/{role_id}/privileges` | `core.authorize` | `remove_privileges_from_role` | oui | `back/core/authorize/router.py:246` |
| POST | `/authorize/roles/{role_id}/privileges` | `core.authorize` | `add_privileges_to_role` | oui | `back/core/authorize/router.py:215` |
| POST | `/authorize/switch-role` | `core.authorize` | `switch_role` | oui | `back/core/authorize/router.py:375` |
| GET | `/authorize/users/{user_id}/assignments` | `core.authorize` | `get_user_assignments` | oui | `back/core/authorize/router.py:311` |
| GET | `/browser/content` | `app.file_share` | `content` | oui | `back/app/file_share/browser_router.py:132` |
| GET | `/browser/entries` | `app.file_share` | `entries` | oui | `back/app/file_share/browser_router.py:93` |
| DELETE | `/browser/entry` | `app.file_share` | `delete_entry` | oui | `back/app/file_share/browser_router.py:67` |
| PATCH | `/browser/entry` | `app.file_share` | `rename_entry` | oui | `back/app/file_share/browser_router.py:60` |
| GET | `/browser/info` | `app.file_share` | `info` | oui | `back/app/file_share/browser_router.py:115` |
| POST | `/browser/network/authorize` | `app.browser` | `network_authorization` | non | `back/app/browser/router.py:17` |
| GET | `/browser/schemes` | `app.file_share` | `schemes` | oui | `back/app/file_share/browser_router.py:74` |
| GET | `/browser/search` | `app.file_share` | `search` | oui | `back/app/file_share/browser_router.py:104` |
| GET | `/browser/status` | `app.browser` | `status` | oui | `back/app/browser/router.py:34` |
| GET | `/browser/thumbnail` | `app.file_share` | `thumbnail` | oui | `back/app/file_share/browser_router.py:122` |
| GET | `/calendars` | `app.calendar` | `read_calendars` | oui | `back/app/calendar/router.py:102` |
| POST | `/calendars` | `app.calendar` | `create_calendar` | oui | `back/app/calendar/router.py:282` |
| GET | `/calendars/connection-options` | `app.calendar` | `connection_options` | oui | `back/app/calendar/router.py:95` |
| GET | `/calendars/events` | `app.calendar` | `read_events` | oui | `back/app/calendar/router.py:159` |
| POST | `/calendars/execution-states` | `app.calendar` | `execution_states` | oui | `back/app/calendar/router.py:151` |
| GET | `/calendars/reminders` | `app.calendar` | `read_reminders` | oui | `back/app/calendar/router.py:134` |
| GET | `/calendars/resources` | `app.calendar` | `search_resources` | oui | `back/app/calendar/router.py:117` |
| GET | `/calendars/{calendar_id:int}` | `app.calendar` | `read_calendar` | oui | `back/app/calendar/router.py:126` |
| DELETE | `/calendars/{calendar_id}` | `app.calendar` | `delete_calendar` | oui | `back/app/calendar/router.py:320` |
| PUT | `/calendars/{calendar_id}` | `app.calendar` | `update_calendar` | oui | `back/app/calendar/router.py:306` |
| GET | `/calendars/{calendar_id}/conflicts` | `app.calendar` | `calendar_conflicts` | oui | `back/app/calendar/router.py:223` |
| POST | `/calendars/{calendar_id}/events` | `app.calendar` | `create_event` | oui | `back/app/calendar/router.py:174` |
| DELETE | `/calendars/{calendar_id}/events/{event_id}` | `app.calendar` | `delete_event` | oui | `back/app/calendar/router.py:247` |
| GET | `/calendars/{calendar_id}/events/{event_id}` | `app.calendar` | `event_detail` | oui | `back/app/calendar/router.py:206` |
| PUT | `/calendars/{calendar_id}/events/{event_id}` | `app.calendar` | `update_event` | oui | `back/app/calendar/router.py:195` |
| GET | `/calendars/{calendar_id}/events/{event_id}/actions` | `app.calendar` | `read_actions` | oui | `back/app/calendar/router.py:256` |
| POST | `/calendars/{calendar_id}/events/{event_id}/actions` | `app.calendar` | `create_action` | oui | `back/app/calendar/router.py:264` |
| PUT | `/calendars/{calendar_id}/events/{event_id}/actions/{action_id}` | `app.calendar` | `update_action` | oui | `back/app/calendar/router.py:273` |
| GET | `/calendars/{calendar_id}/events/{event_id}/history` | `app.calendar` | `event_history` | oui | `back/app/calendar/router.py:214` |
| POST | `/calendars/{calendar_id}/events/{event_id}/resolve` | `app.calendar` | `resolve_conflict` | oui | `back/app/calendar/router.py:231` |
| POST | `/calendars/{calendar_id}/executions/{execution_id}/relaunch` | `app.calendar` | `relaunch_execution` | oui | `back/app/calendar/router.py:296` |
| GET | `/calendars/{calendar_id}/process-options` | `app.calendar` | `read_event_process_options` | oui | `back/app/calendar/router.py:185` |
| GET | `/calendars/{calendar_id}/sync-runs` | `app.calendar` | `sync_runs` | oui | `back/app/calendar/router.py:240` |
| POST | `/calendars/{calendar_id}/test` | `app.calendar` | `test_calendar` | oui | `back/app/calendar/router.py:331` |
| GET | `/catalogue` | `app.process` | `read_catalogue` | oui | `back/app/process/router.py:104` |
| GET | `/chat/agents/{agent_id}/avatar` | `app.chat` | `read_agent_avatar` | oui | `back/app/chat/router.py:562` |
| GET | `/chat/agents/{agent_id}/profile` | `app.chat` | `read_agent_profile` | oui | `back/app/chat/router.py:582` |
| DELETE | `/chat/desktop-screen` | `app.chat` | `disconnect_desktop_screen` | oui | `back/app/chat/router.py:241` |
| POST | `/chat/desktop-screen/poll` | `app.chat` | `poll_desktop_screen` | oui | `back/app/chat/router.py:225` |
| POST | `/chat/desktop-screen/{identifier}/complete` | `app.chat` | `complete_desktop_screen` | oui | `back/app/chat/router.py:250` |
| GET | `/chat/documents/{document_id}/conversation` | `app.chat` | `read_document_conversation_preference` | oui | `back/app/chat/router.py:270` |
| PUT | `/chat/documents/{document_id}/conversation` | `app.chat` | `update_document_conversation_preference` | oui | `back/app/chat/router.py:283` |
| GET | `/chat/emojis/frequent` | `app.chat` | `read_frequent_emojis` | oui | `back/app/chat/router.py:481` |
| POST | `/chat/emojis/usage` | `app.chat` | `create_emoji_usage` | oui | `back/app/chat/router.py:490` |
| GET | `/chat/identities` | `app.chat` | `read_identity_mappings` | oui | `back/app/chat/router.py:500` |
| DELETE | `/chat/identities/{service_id}` | `app.chat` | `delete_identity_mapping` | oui | `back/app/chat/router.py:530` |
| PUT | `/chat/identities/{service_id}` | `app.chat` | `update_identity_mapping` | oui | `back/app/chat/router.py:509` |
| GET | `/chat/inbox` | `app.chat` | `read_inbox` | oui | `back/app/chat/router.py:436` |
| GET | `/chat/push/configuration` | `app.chat` | `read_push_configuration` | oui | `back/app/chat/router.py:448` |
| DELETE | `/chat/push/subscriptions` | `app.chat` | `remove_push_subscription` | oui | `back/app/chat/router.py:471` |
| POST | `/chat/push/subscriptions` | `app.chat` | `create_push_subscription` | oui | `back/app/chat/router.py:458` |
| GET | `/chat/recipients` | `app.chat` | `read_recipients` | oui | `back/app/chat/router.py:537` |
| GET | `/chat/rooms` | `app.chat` | `read_rooms` | oui | `back/app/chat/router.py:597` |
| POST | `/chat/rooms` | `app.chat` | `create_room` | oui | `back/app/chat/router.py:629` |
| GET | `/chat/rooms/{room_id}` | `app.chat` | `read_room` | oui | `back/app/chat/router.py:659` |
| PATCH | `/chat/rooms/{room_id}` | `app.chat` | `update_room_preferences` | oui | `back/app/chat/router.py:679` |
| GET | `/chat/rooms/{room_id}/activity` | `app.chat` | `read_activity` | oui | `back/app/chat/router.py:1170` |
| GET | `/chat/rooms/{room_id}/activity/{round_id}` | `app.chat` | `read_activity_detail` | oui | `back/app/chat/router.py:1185` |
| POST | `/chat/rooms/{room_id}/activity/{round_id}/control` | `app.chat` | `control_response` | oui | `back/app/chat/router.py:1199` |
| PATCH | `/chat/rooms/{room_id}/archive` | `app.chat` | `update_room_archive` | oui | `back/app/chat/router.py:697` |
| POST | `/chat/rooms/{room_id}/attachments` | `app.chat` | `create_attachment_message` | oui | `back/app/chat/router.py:1462` |
| POST | `/chat/rooms/{room_id}/calls` | `app.chat` | `start_call` | oui | `back/app/chat/router.py:1683` |
| GET | `/chat/rooms/{room_id}/calls/active` | `app.chat` | `read_active_call` | oui | `back/app/chat/router.py:1742` |
| GET | `/chat/rooms/{room_id}/calls/status` | `app.chat` | `read_voice_call_status` | oui | `back/app/chat/router.py:1656` |
| DELETE | `/chat/rooms/{room_id}/calls/{call_id}` | `app.chat` | `stop_call` | oui | `back/app/chat/router.py:1801` |
| POST | `/chat/rooms/{room_id}/calls/{call_id}/candidates` | `app.chat` | `add_call_candidate` | oui | `back/app/chat/router.py:1766` |
| GET | `/chat/rooms/{room_id}/commands` | `app.chat` | `read_room_commands` | oui | `back/app/chat/router.py:738` |
| GET | `/chat/rooms/{room_id}/deep` | `app.chat` | `read_deep_room` | oui | `back/app/chat/router.py:752` |
| GET | `/chat/rooms/{room_id}/deep/{submission_id}/events` | `app.chat` | `read_deep_events` | oui | `back/app/chat/router.py:758` |
| POST | `/chat/rooms/{room_id}/deep/{submission_id}/stop` | `app.chat` | `stop_deep_room_submission` | oui | `back/app/chat/router.py:769` |
| POST | `/chat/rooms/{room_id}/dictation` | `app.chat` | `transcribe_dictation` | oui | `back/app/chat/router.py:1411` |
| GET | `/chat/rooms/{room_id}/documents` | `app.chat` | `read_room_documents` | oui | `back/app/chat/router.py:1237` |
| POST | `/chat/rooms/{room_id}/documents` | `app.chat` | `create_room_document` | oui | `back/app/chat/router.py:1267` |
| GET | `/chat/rooms/{room_id}/draft` | `app.chat` | `get_private_draft` | oui | `back/app/chat/router.py:1833` |
| PUT | `/chat/rooms/{room_id}/draft` | `app.chat` | `save_private_draft` | oui | `back/app/chat/router.py:1840` |
| DELETE | `/chat/rooms/{room_id}/draft/files/{key}` | `app.chat` | `discard_private_draft_file` | oui | `back/app/chat/router.py:1862` |
| POST | `/chat/rooms/{room_id}/draft/files/{key}` | `app.chat` | `upload_private_draft_file` | oui | `back/app/chat/router.py:1850` |
| GET | `/chat/rooms/{room_id}/files/{file_id}` | `app.chat` | `download_file` | oui | `back/app/chat/router.py:1611` |
| PATCH | `/chat/rooms/{room_id}/files/{file_id}` | `app.chat` | `rename_chat_attachment` | oui | `back/app/chat/router.py:1601` |
| GET | `/chat/rooms/{room_id}/interactions/{interaction_id}` | `app.chat` | `read_interaction` | oui | `back/app/chat/router.py:1313` |
| POST | `/chat/rooms/{room_id}/interactions/{interaction_id}/answer` | `app.chat` | `answer_interaction` | oui | `back/app/chat/router.py:1322` |
| GET | `/chat/rooms/{room_id}/messages` | `app.chat` | `read_messages` | oui | `back/app/chat/router.py:777` |
| POST | `/chat/rooms/{room_id}/messages` | `app.chat` | `create_message` | oui | `back/app/chat/router.py:1342` |
| GET | `/chat/rooms/{room_id}/messages/{message_id}/mcp-apps/{presentation_id}` | `app.chat` | `open_message_mcp_app` | oui | `back/app/chat/router.py:799` |
| POST | `/chat/rooms/{room_id}/messages/{message_id}/mcp-apps/{presentation_id}` | `app.chat` | `filter_message_mcp_app` | oui | `back/app/chat/router.py:807` |
| GET | `/chat/rooms/{room_id}/messages/{message_id}/previews` | `app.chat` | `read_message_previews` | oui | `back/app/chat/router.py:945` |
| GET | `/chat/rooms/{room_id}/messages/{message_id}/previews/content` | `app.chat` | `read_message_preview_content` | oui | `back/app/chat/router.py:1124` |
| GET | `/chat/rooms/{room_id}/messages/{message_id}/previews/image` | `app.chat` | `read_message_preview_image` | oui | `back/app/chat/router.py:1071` |
| POST | `/chat/rooms/{room_id}/messages/{message_id}/previews/repository` | `app.chat` | `open_message_directory_repository` | oui | `back/app/chat/router.py:1040` |
| POST | `/chat/rooms/{room_id}/messages/{message_id}/speech` | `app.chat` | `read_message_speech` | oui | `back/app/chat/router.py:846` |
| PATCH | `/chat/rooms/{room_id}/messages/{message_id}/topic` | `app.chat` | `update_message_topic` | oui | `back/app/chat/router.py:914` |
| POST | `/chat/rooms/{room_id}/mute` | `app.chat` | `set_muted` | oui | `back/app/chat/router.py:1593` |
| GET | `/chat/rooms/{room_id}/processes` | `app.chat` | `read_room_processes` | oui | `back/app/chat/router.py:1295` |
| POST | `/chat/rooms/{room_id}/read` | `app.chat` | `mark_read` | oui | `back/app/chat/router.py:1585` |
| GET | `/chat/rooms/{room_id}/repositories` | `app.chat` | `discover_room_repositories` | oui | `back/app/chat/router.py:1001` |
| POST | `/chat/rooms/{room_id}/repositories` | `app.chat` | `open_room_repository` | oui | `back/app/chat/router.py:1017` |
| GET | `/chat/rooms/{room_id}/speech/status` | `app.chat` | `read_message_speech_status` | oui | `back/app/chat/router.py:820` |
| GET | `/chat/rooms/{room_id}/tasks` | `app.chat` | `read_room_tasks` | oui | `back/app/chat/router.py:1216` |
| PATCH | `/chat/rooms/{room_id}/topic` | `app.chat` | `update_room_topic` | oui | `back/app/chat/router.py:714` |
| GET | `/chat/status` | `app.chat` | `read_status` | oui | `back/app/chat/router.py:426` |
| GET | `/chat/viewer-agents` | `app.chat` | `read_viewer_agents` | oui | `back/app/chat/router.py:555` |
| POST | `/code/agents/{agent_id}/repository` | `app.code` | `open_agent_repository` | oui | `back/app/code/router.py:26` |
| GET | `/code/rooms/{room_id}` | `app.code` | `room_workspaces` | oui | `back/app/code/router.py:52` |
| POST | `/code/sessions/{identifier}/heartbeat` | `app.code` | `heartbeat` | oui | `back/app/code/router.py:99` |
| POST | `/code/sessions/{identifier}/navigate` | `app.code` | `navigate_session` | oui | `back/app/code/router.py:85` |
| POST | `/code/sessions/{identifier}/resume` | `app.code` | `resume` | oui | `back/app/code/router.py:121` |
| GET | `/code/workspaces/{identifier}` | `app.code` | `get_workspace` | oui | `back/app/code/router.py:41` |
| POST | `/code/workspaces/{identifier}/sessions` | `app.code` | `create_session` | oui | `back/app/code/router.py:68` |
| GET | `/codex/runtime-credential` | `bridge.codex` | `runtime_credential` | non | `back/bridge/codex/router.py:31` |
| GET | `/connections` | `app.connection` | `list_connections` | oui | `back/app/connection/router.py:340` |
| POST | `/connections` | `app.connection` | `create_connection` | oui | `back/app/connection/router.py:370` |
| GET | `/connections/find-by-param` | `app.connection` | `find_agents_by_param` | oui | `back/app/connection/router.py:228` |
| GET | `/connections/function-permissions` | `app.connection` | `list_function_permissions` | oui | `back/app/connection/router.py:115` |
| GET | `/connections/oauth/client-metadata` | `app.connection` | `oauth_client_metadata` | non | `back/app/connection/router.py:162` |
| GET | `/connections/oauth/client-metadata/loopback/{scheme}/{host}/{port}` | `app.connection` | `oauth_local_client_metadata` | non | `back/app/connection/router.py:168` |
| GET | `/connections/overview` | `app.connection` | `list_connection_overviews` | oui | `back/app/connection/router.py:326` |
| GET | `/connections/permission-options` | `app.connection` | `permission_connection_options` | oui | `back/app/connection/router.py:132` |
| POST | `/connections/refresh-tools` | `app.connection` | `refresh_connections_and_tool_catalogs` | oui | `back/app/connection/router.py:286` |
| GET | `/connections/service-options` | `app.connection` | `connection_tool_options` | oui | `back/app/connection/router.py:124` |
| POST | `/connections/sync-integrated` | `app.connection` | `sync_integrated_connections` | oui | `back/app/connection/router.py:298` |
| POST | `/connections/test-mcp-tools` | `app.connection` | `test_mcp_tools` | oui | `back/app/connection/router.py:685` |
| DELETE | `/connections/{connection_id}` | `app.connection` | `delete_connection` | oui | `back/app/connection/router.py:482` |
| GET | `/connections/{connection_id}` | `app.connection` | `get_connection` | oui | `back/app/connection/router.py:356` |
| PATCH | `/connections/{connection_id}` | `app.connection` | `update_connection` | oui | `back/app/connection/router.py:412` |
| PUT | `/connections/{connection_id}/capabilities` | `app.connection` | `set_capability_policy` | oui | `back/app/connection/router.py:808` |
| GET | `/connections/{connection_id}/functions` | `app.connection` | `list_connection_functions` | oui | `back/app/connection/router.py:747` |
| PUT | `/connections/{connection_id}/functions/{function_name}` | `app.connection` | `set_connection_function` | oui | `back/app/connection/router.py:756` |
| PUT | `/connections/{connection_id}/functions/{function_name}/global` | `app.connection` | `set_connection_function_global` | oui | `back/app/connection/router.py:770` |
| PUT | `/connections/{connection_id}/management-scope` | `app.connection` | `update_management_scope` | oui | `back/app/connection/router.py:507` |
| DELETE | `/connections/{connection_id}/oauth` | `app.connection` | `oauth_disconnect` | oui | `back/app/connection/router.py:221` |
| GET | `/connections/{connection_id}/oauth` | `app.connection` | `oauth_status` | oui | `back/app/connection/router.py:177` |
| POST | `/connections/{connection_id}/oauth/callback` | `app.connection` | `oauth_callback` | oui | `back/app/connection/router.py:197` |
| POST | `/connections/{connection_id}/oauth/device` | `app.connection` | `oauth_device` | oui | `back/app/connection/router.py:208` |
| POST | `/connections/{connection_id}/oauth/start` | `app.connection` | `oauth_start` | oui | `back/app/connection/router.py:187` |
| GET | `/connections/{connection_id}/params` | `app.connection` | `get_connection_params` | oui | `back/app/connection/router.py:531` |
| POST | `/connections/{connection_id}/params` | `app.connection` | `create_or_update_param` | oui | `back/app/connection/router.py:578` |
| POST | `/connections/{connection_id}/params/bulk` | `app.connection` | `create_or_update_params_bulk` | oui | `back/app/connection/router.py:605` |
| DELETE | `/connections/{connection_id}/params/{param_name}` | `app.connection` | `delete_param` | oui | `back/app/connection/router.py:667` |
| GET | `/connections/{connection_id}/params/{param_name}` | `app.connection` | `get_single_param` | oui | `back/app/connection/router.py:551` |
| PATCH | `/connections/{connection_id}/params/{param_name}` | `app.connection` | `update_connection_param` | oui | `back/app/connection/router.py:632` |
| POST | `/connections/{connection_id}/test` | `app.connection` | `test_connection` | oui | `back/app/connection/router.py:737` |
| PUT | `/connections/{connection_id}/voice-auto-answer` | `app.connection` | `update_voice_auto_answer` | oui | `back/app/connection/router.py:521` |
| POST | `/console/connections/{connection_id}/generate-key` | `app.console` | `generate_connection_key` | oui | `back/app/console/router.py:87` |
| POST | `/console/connections/{connection_id}/install-editor` | `app.console` | `install_connection_code_editor` | oui | `back/app/console/router.py:161` |
| POST | `/console/connections/{connection_id}/install-helper` | `app.console` | `install_connection_galaris_exec` | oui | `back/app/console/router.py:126` |
| GET | `/console/connections/{connection_id}/software` | `app.console` | `connection_software` | oui | `back/app/console/router.py:113` |
| POST | `/console/connections/{connection_id}/test` | `app.console` | `test_connection` | oui | `back/app/console/router.py:98` |
| POST | `/console/embedded/provision` | `app.console` | `provision_embedded` | oui | `back/app/console/router.py:144` |
| POST | `/console/executor/action` | `app.console` | `executor_action` | oui | `back/app/console/router.py:203` |
| GET | `/console/executor/availability` | `app.console` | `executor_availability` | oui | `back/app/console/router.py:186` |
| GET | `/console/executor/status` | `app.console` | `executor_status` | oui | `back/app/console/router.py:192` |
| POST | `/console/host-key/scan` | `app.console` | `scan_host_key` | oui | `back/app/console/router.py:68` |
| GET | `/contacts` | `app.contact` | `read_contacts` | oui | `back/app/contact/router.py:67` |
| POST | `/contacts` | `app.contact` | `create_contact` | oui | `back/app/contact/router.py:84` |
| GET | `/contacts/defaults` | `app.contact` | `read_contact_defaults` | oui | `back/app/contact/router.py:36` |
| GET | `/contacts/discovery` | `app.contact` | `read_contact_discovery` | oui | `back/app/contact/router.py:55` |
| DELETE | `/contacts/{contact_item_id}` | `app.contact` | `forget_contact` | oui | `back/app/contact/router.py:142` |
| GET | `/contacts/{contact_item_id}` | `app.contact` | `read_contact` | oui | `back/app/contact/router.py:94` |
| PATCH | `/contacts/{contact_item_id}` | `app.contact` | `update_contact` | oui | `back/app/contact/router.py:107` |
| POST | `/contacts/{source_contact_item_id}/merge` | `app.contact` | `merge_contacts` | oui | `back/app/contact/router.py:122` |
| GET | `/conversations/agents/{agent_id}/active-work` | `app.conversation` | `read_agent_active_work` | oui | `back/app/conversation/router.py:33` |
| GET | `/conversations/messages` | `app.conversation` | `read_conversation_messages` | oui | `back/app/conversation/router.py:52` |
| DELETE | `/conversations/rounds/{round_id}` | `app.conversation` | `delete_conversation_round` | oui | `back/app/conversation/router.py:161` |
| GET | `/conversations/rounds/{round_id}` | `app.conversation` | `read_conversation_round` | oui | `back/app/conversation/router.py:95` |
| GET | `/conversations/rounds/{round_id}/dataset` | `app.conversation` | `export_conversation_round` | oui | `back/app/conversation/router.py:123` |
| POST | `/conversations/rounds/{round_id}/delivery-resolution` | `app.conversation` | `resolve_conversation_delivery` | oui | `back/app/conversation/router.py:136` |
| PUT | `/conversations/rounds/{round_id}/topic` | `app.conversation` | `update_conversation_round_topic` | oui | `back/app/conversation/router.py:101` |
| GET | `/dashboard` | `app.dashboard` | `read_dashboard` | oui | `back/app/dashboard/router.py:17` |
| GET | `/datasets` | `app.document` | `list_datasets` | oui | `back/app/document/data/router.py:134` |
| POST | `/datasets` | `app.document` | `create_dataset` | oui | `back/app/document/data/router.py:149` |
| GET | `/datasets/library/facets` | `app.document` | `library_facets` | oui | `back/app/document/data/router.py:175` |
| POST | `/datasets/library/move` | `app.document` | `move_placement` | oui | `back/app/document/data/router.py:207` |
| GET | `/datasets/tags` | `app.document` | `list_tags` | oui | `back/app/document/data/router.py:159` |
| POST | `/datasets/tags` | `app.document` | `create_tag` | oui | `back/app/document/data/router.py:166` |
| DELETE | `/datasets/tags/{identity}` | `app.document` | `delete_tag` | oui | `back/app/document/data/router.py:190` |
| PUT | `/datasets/tags/{identity}` | `app.document` | `update_tag` | oui | `back/app/document/data/router.py:182` |
| POST | `/datasets/tags/{identity}/sort` | `app.document` | `sort_tag` | oui | `back/app/document/data/router.py:199` |
| DELETE | `/datasets/{identity}` | `app.document` | `delete_dataset` | oui | `back/app/document/data/router.py:252` |
| GET | `/datasets/{identity}` | `app.document` | `read_dataset` | oui | `back/app/document/data/router.py:215` |
| PATCH | `/datasets/{identity}` | `app.document` | `update_dataset` | oui | `back/app/document/data/router.py:241` |
| GET | `/datasets/{identity}/attachments` | `app.document` | `attachments` | oui | `back/app/document/data/router.py:337` |
| POST | `/datasets/{identity}/attachments` | `app.document` | `attach` | oui | `back/app/document/data/router.py:345` |
| PATCH | `/datasets/{identity}/attachments/{attachment_id}` | `app.document` | `rename_dataset_attachment` | oui | `back/app/document/data/router.py:355` |
| PUT | `/datasets/{identity}/classification` | `app.document` | `classify` | oui | `back/app/document/data/router.py:363` |
| PUT | `/datasets/{identity}/content` | `app.document` | `write_dataset` | oui | `back/app/document/data/router.py:223` |
| GET | `/datasets/{identity}/owner` | `app.document` | `owner_options` | oui | `back/app/document/data/router.py:292` |
| PATCH | `/datasets/{identity}/owner` | `app.document` | `transfer_owner` | oui | `back/app/document/data/router.py:299` |
| GET | `/datasets/{identity}/revisions` | `app.document` | `read_history` | oui | `back/app/document/data/router.py:260` |
| GET | `/datasets/{identity}/revisions/{number}` | `app.document` | `read_revision` | oui | `back/app/document/data/router.py:267` |
| POST | `/datasets/{identity}/revisions/{number}/restore` | `app.document` | `restore_revision` | oui | `back/app/document/data/router.py:275` |
| GET | `/datasets/{identity}/sharing` | `app.document` | `sharing` | oui | `back/app/document/data/router.py:285` |
| PUT | `/datasets/{identity}/sharing` | `app.document` | `set_grant` | oui | `back/app/document/data/router.py:327` |
| PUT | `/datasets/{identity}/sharing-level` | `app.document` | `sharing_level` | oui | `back/app/document/data/router.py:309` |
| GET | `/datasets/{identity}/usages` | `app.document` | `usages` | oui | `back/app/document/data/router.py:318` |
| GET | `/definitions` | `app.process` | `read_definitions` | oui | `back/app/process/router.py:164` |
| POST | `/definitions` | `app.process` | `create_definition` | oui | `back/app/process/router.py:178` |
| POST | `/definitions/sync` | `app.process` | `sync_definitions` | oui | `back/app/process/router.py:189` |
| DELETE | `/definitions/{process_id}` | `app.process` | `delete_definition` | oui | `back/app/process/router.py:223` |
| GET | `/definitions/{process_id}` | `app.process` | `read_definition` | oui | `back/app/process/router.py:201` |
| PUT | `/definitions/{process_id}` | `app.process` | `update_definition` | oui | `back/app/process/router.py:207` |
| POST | `/desktop-mcp` | `app.services` | `register_desktop_relay` | oui | `back/app/services/desktop_relay_router.py:30` |
| POST | `/desktop-mcp/{identifier}/complete` | `app.services` | `complete_desktop_relay` | non | `back/app/services/desktop_relay_router.py:57` |
| POST | `/desktop-mcp/{identifier}/poll` | `app.services` | `poll_desktop_relay` | non | `back/app/services/desktop_relay_router.py:44` |
| POST | `/documents` | `app.document` | `create_managed_document` | oui | `back/app/document/router.py:246` |
| GET | `/documents/folder-collections` | `app.document` | `read_folder_collection` | oui | `back/app/document/router.py:105` |
| GET | `/documents/folder-collections/{folder_id}` | `app.document` | `read_folder_collection` | oui | `back/app/document/router.py:105` |
| GET | `/documents/folders` | `app.document` | `read_document_folders` | oui | `back/app/document/router.py:587` |
| GET | `/documents/formats` | `app.document` | `read_document_formats` | oui | `back/app/document/router.py:97` |
| POST | `/documents/icons/resolve` | `app.document` | `resolve_document_icons` | oui | `back/app/document/router.py:435` |
| POST | `/documents/import` | `app.document` | `import_uploaded_document` | oui | `back/app/document/router.py:266` |
| POST | `/documents/import-archive` | `app.document` | `expand_document_archive` | oui | `back/app/document/router.py:290` |
| GET | `/documents/import-formats` | `app.document` | `read_import_formats` | oui | `back/app/document/router.py:254` |
| GET | `/documents/keywords` | `app.document` | `read_document_keywords` | oui | `back/app/document/router.py:383` |
| POST | `/documents/library` | `app.document` | `browse_managed_documents` | oui | `back/app/document/router.py:401` |
| GET | `/documents/library/agents` | `app.document` | `read_document_agents` | oui | `back/app/document/router.py:417` |
| POST | `/documents/library/keywords` | `app.document` | `change_library_keywords` | oui | `back/app/document/router.py:425` |
| POST | `/documents/library/owners` | `app.document` | `transfer_document_batch` | oui | `back/app/document/router.py:462` |
| POST | `/documents/link-card/thumbnail` | `app.document` | `read_link_card_thumbnail` | oui | `back/app/document/router.py:759` |
| PUT | `/documents/order` | `app.document` | `reorder_personal_documents` | oui | `back/app/document/router.py:472` |
| POST | `/documents/order/batch` | `app.document` | `move_document_batch` | oui | `back/app/document/router.py:452` |
| PUT | `/documents/order/sort` | `app.document` | `sort_personal_documents` | oui | `back/app/document/router.py:482` |
| GET | `/documents/owner-options` | `app.document` | `read_document_owner_options` | oui | `back/app/document/router.py:602` |
| GET | `/documents/tag-icons` | `app.document` | `read_personal_tag_icons` | oui | `back/app/document/router.py:492` |
| POST | `/documents/tag-icons` | `app.document` | `upload_personal_tag_icon` | oui | `back/app/document/router.py:497` |
| GET | `/documents/tags` | `app.document` | `read_personal_document_tags` | oui | `back/app/document/router.py:523` |
| POST | `/documents/tags` | `app.document` | `create_personal_document_tag` | oui | `back/app/document/router.py:529` |
| DELETE | `/documents/tags/{tag_id}` | `app.document` | `delete_personal_document_tag` | oui | `back/app/document/router.py:563` |
| PUT | `/documents/tags/{tag_id}` | `app.document` | `update_personal_document_tag` | oui | `back/app/document/router.py:555` |
| GET | `/documents/tags/{tag_id}/sharing` | `app.document` | `read_folder_sharing` | oui | `back/app/document/router.py:537` |
| PUT | `/documents/tags/{tag_id}/sharing` | `app.document` | `update_folder_sharing` | oui | `back/app/document/router.py:546` |
| DELETE | `/documents/{document_id}` | `app.document` | `delete_managed_document` | oui | `back/app/document/router.py:965` |
| GET | `/documents/{document_id}` | `app.document` | `read_managed_document` | oui | `back/app/document/router.py:921` |
| PATCH | `/documents/{document_id}` | `app.document` | `update_human_document` | oui | `back/app/document/router.py:979` |
| GET | `/documents/{document_id}/app-permissions` | `app.document` | `read_app_permissions` | oui | `back/app/document/router.py:168` |
| PUT | `/documents/{document_id}/app-permissions/{app_key}/{alias}` | `app.document` | `update_app_permission` | oui | `back/app/document/router.py:176` |
| POST | `/documents/{document_id}/apps/{app_id}/datasets/{alias}` | `app.document` | `access_app_dataset` | oui | `back/app/document/router.py:187` |
| GET | `/documents/{document_id}/attachments` | `app.document` | `list_document_attachments` | oui | `back/app/document/router.py:1214` |
| POST | `/documents/{document_id}/attachments` | `app.document` | `add_document_attachment` | oui | `back/app/document/router.py:1233` |
| DELETE | `/documents/{document_id}/attachments/{attachment_id}` | `app.document` | `delete_document_attachment` | oui | `back/app/document/router.py:1360` |
| GET | `/documents/{document_id}/attachments/{attachment_id}` | `app.document` | `read_document_attachment` | oui | `back/app/document/router.py:1315` |
| PATCH | `/documents/{document_id}/attachments/{attachment_id}` | `app.document` | `rename_document_attachment` | oui | `back/app/document/router.py:1284` |
| GET | `/documents/{document_id}/attachments/{attachment_id}/info` | `app.document` | `read_document_attachment_info` | oui | `back/app/document/router.py:1298` |
| GET | `/documents/{document_id}/attachments/{attachment_id}/thumbnail` | `app.document` | `read_document_attachment_thumbnail` | oui | `back/app/document/router.py:1253` |
| DELETE | `/documents/{document_id}/collaborators/{agent_id}` | `app.document` | `remove_managed_document_grant` | oui | `back/app/document/router.py:1183` |
| PUT | `/documents/{document_id}/collaborators/{agent_id}` | `app.document` | `set_managed_document_grant` | oui | `back/app/document/router.py:1149` |
| GET | `/documents/{document_id}/content-revisions` | `app.document` | `list_managed_document_content_revisions` | oui | `back/app/document/router.py:648` |
| GET | `/documents/{document_id}/content-revisions/{revision}` | `app.document` | `read_managed_document_content_revision` | oui | `back/app/document/router.py:674` |
| GET | `/documents/{document_id}/content-revisions/{revision}/diff` | `app.document` | `diff_managed_document_content_revision` | oui | `back/app/document/router.py:698` |
| POST | `/documents/{document_id}/content-revisions/{revision}/restore` | `app.document` | `restore_managed_document_content_revision` | oui | `back/app/document/router.py:722` |
| GET | `/documents/{document_id}/dataset-attachments` | `app.document` | `read_document_datasets` | oui | `back/app/document/router.py:835` |
| PUT | `/documents/{document_id}/dataset-attachments` | `app.document` | `attach_document_dataset` | oui | `back/app/document/router.py:890` |
| DELETE | `/documents/{document_id}/dataset-attachments/{dataset_id}` | `app.document` | `detach_document_dataset` | oui | `back/app/document/router.py:902` |
| POST | `/documents/{document_id}/export-bundle` | `app.document` | `export_document_bundle` | oui | `back/app/document/router.py:784` |
| POST | `/documents/{document_id}/export-pdf` | `app.document` | `export_managed_document_pdf` | oui | `back/app/document/router.py:797` |
| PATCH | `/documents/{document_id}/folder` | `app.document` | `move_managed_document` | oui | `back/app/document/router.py:1021` |
| PATCH | `/documents/{document_id}/global-access` | `app.document` | `set_managed_document_global_access` | oui | `back/app/document/router.py:1120` |
| DELETE | `/documents/{document_id}/grants/{agent_id}` | `app.document` | `remove_document_grant` | oui | `back/app/document/router.py:1417` |
| PUT | `/documents/{document_id}/grants/{agent_id}` | `app.document` | `set_document_grant` | oui | `back/app/document/router.py:1385` |
| PUT | `/documents/{document_id}/icon` | `app.document` | `save_document_icon` | oui | `back/app/document/router.py:442` |
| POST | `/documents/{document_id}/import-image` | `app.document` | `import_document_image` | oui | `back/app/document/router.py:749` |
| GET | `/documents/{document_id}/internal-attachments` | `app.document` | `read_internal_attachments` | oui | `back/app/document/router.py:845` |
| PUT | `/documents/{document_id}/internal-attachments` | `app.document` | `change_internal_attachments` | oui | `back/app/document/router.py:856` |
| POST | `/documents/{document_id}/link-card` | `app.document` | `create_document_link_card` | oui | `back/app/document/router.py:774` |
| PATCH | `/documents/{document_id}/owner` | `app.document` | `change_document_owner` | oui | `back/app/document/router.py:1058` |
| PUT | `/documents/{document_id}/parent` | `app.document` | `move_personal_subdocument` | oui | `back/app/document/router.py:513` |
| GET | `/documents/{document_id}/process-attachments` | `app.document` | `read_document_processes` | oui | `back/app/document/router.py:868` |
| PUT | `/documents/{document_id}/process-attachments` | `app.document` | `attach_document_process` | oui | `back/app/document/router.py:878` |
| GET | `/documents/{document_id}/sharing` | `app.document` | `read_document_sharing` | oui | `back/app/document/router.py:994` |
| PUT | `/documents/{document_id}/sharing` | `app.document` | `update_document_sharing` | oui | `back/app/document/router.py:1002` |
| PUT | `/documents/{document_id}/sharing-level` | `app.document` | `update_document_sharing_level` | oui | `back/app/document/router.py:1010` |
| GET | `/documents/{document_id}/source` | `app.document` | `read_document_source` | oui | `back/app/document/router.py:946` |
| GET | `/documents/{document_id}/summary` | `app.document` | `read_document_summary` | oui | `back/app/document/router.py:127` |
| PUT | `/documents/{document_id}/summary` | `app.document` | `edit_document_summary` | oui | `back/app/document/router.py:138` |
| POST | `/documents/{document_id}/summary/regenerate` | `app.document` | `regenerate_document_summary` | oui | `back/app/document/router.py:149` |
| PUT | `/documents/{document_id}/tags` | `app.document` | `move_personal_document` | oui | `back/app/document/router.py:505` |
| DELETE | `/documents/{document_id}/tags/{tag_id}` | `app.document` | `remove_personal_document_tag` | oui | `back/app/document/router.py:579` |
| PUT | `/documents/{document_id}/tags/{tag_id}` | `app.document` | `add_personal_document_tag` | oui | `back/app/document/router.py:571` |
| POST | `/documents/{document_id}/thumbnail` | `app.document` | `read_document_thumbnail` | oui | `back/app/document/router.py:814` |
| GET | `/dream/memory/{item_id}/actions` | `app.dream` | `read_memory_dream_actions` | oui | `back/app/dream/router.py:81` |
| POST | `/dream/memory/{item_id}/actions/{action}` | `app.dream` | `run_memory_dream_action` | oui | `back/app/dream/router.py:92` |
| GET | `/dream/overview` | `app.dream` | `read_dream_overview` | oui | `back/app/dream/router.py:123` |
| GET | `/dream/receipts` | `app.dream` | `read_dream_receipts` | oui | `back/app/dream/router.py:130` |
| GET | `/dream/receipts/{receipt_id}` | `app.dream` | `read_dream_receipt` | oui | `back/app/dream/router.py:206` |
| GET | `/dream/runtime` | `app.dream` | `read_dream_runtime` | oui | `back/app/dream/router.py:116` |
| GET | `/dream/topic-assignment` | `app.dream` | `read_topic_assignment` | oui | `back/app/dream/router.py:165` |
| GET | `/evaluation/candidates` | `app.lab` | `read_candidates` | oui | `back/app/lab/router.py:228` |
| GET | `/evaluation/config` | `app.lab` | `read_config` | oui | `back/app/lab/router.py:222` |
| GET | `/evaluation/dispatcher/candidates` | `app.lab` | `read_dispatcher_candidates` | oui | `back/app/lab/router.py:390` |
| DELETE | `/evaluation/dispatcher/cases/{case_id}` | `app.lab` | `delete_dispatcher_case` | oui | `back/app/lab/router.py:435` |
| PATCH | `/evaluation/dispatcher/cases/{case_id}` | `app.lab` | `update_dispatcher_case` | oui | `back/app/lab/router.py:424` |
| POST | `/evaluation/dispatcher/cases/{case_id}/duplicate` | `app.lab` | `duplicate_dispatcher_case` | oui | `back/app/lab/router.py:446` |
| POST | `/evaluation/dispatcher/cases/{case_id}/generate-expected` | `app.lab` | `generate_dispatcher_expected` | oui | `back/app/lab/router.py:475` |
| POST | `/evaluation/dispatcher/cases/{case_id}/restore-source` | `app.lab` | `restore_dispatcher_case` | oui | `back/app/lab/router.py:455` |
| GET | `/evaluation/dispatcher/datasets` | `app.lab` | `read_dispatcher_datasets` | oui | `back/app/lab/router.py:308` |
| POST | `/evaluation/dispatcher/datasets` | `app.lab` | `create_dispatcher_dataset` | oui | `back/app/lab/router.py:318` |
| DELETE | `/evaluation/dispatcher/datasets/{dataset_id}` | `app.lab` | `delete_dispatcher_dataset` | oui | `back/app/lab/router.py:357` |
| PATCH | `/evaluation/dispatcher/datasets/{dataset_id}` | `app.lab` | `update_dispatcher_dataset` | oui | `back/app/lab/router.py:326` |
| GET | `/evaluation/dispatcher/datasets/{dataset_id}/cases` | `app.lab` | `read_dispatcher_cases` | oui | `back/app/lab/router.py:364` |
| POST | `/evaluation/dispatcher/datasets/{dataset_id}/cases` | `app.lab` | `create_dispatcher_case` | oui | `back/app/lab/router.py:377` |
| POST | `/evaluation/dispatcher/datasets/{dataset_id}/cases/from-task` | `app.lab` | `import_dispatcher_case` | oui | `back/app/lab/router.py:408` |
| GET | `/evaluation/dispatcher/datasets/{dataset_id}/runs` | `app.lab` | `read_dispatcher_runs` | oui | `back/app/lab/router.py:503` |
| POST | `/evaluation/dispatcher/datasets/{dataset_id}/runs` | `app.lab` | `start_dispatcher_run` | oui | `back/app/lab/router.py:492` |
| GET | `/evaluation/dispatcher/runs/{run_id}` | `app.lab` | `read_dispatcher_run` | oui | `back/app/lab/router.py:515` |
| POST | `/evaluation/dispatcher/runs/{run_id}/analyze` | `app.lab` | `analyze_dispatcher_run` | oui | `back/app/lab/router.py:524` |
| POST | `/evaluation/dispatcher/runs/{run_id}/cancel` | `app.lab` | `cancel_dispatcher_run` | oui | `back/app/lab/router.py:537` |
| GET | `/evaluation/executor-prompts/defaults` | `app.lab` | `read_executor_prompt_defaults` | oui | `back/app/lab/router.py:552` |
| GET | `/evaluation/mechanisms` | `app.lab` | `read_mechanisms` | oui | `back/app/lab/router.py:558` |
| PATCH | `/evaluation/memory_extraction/datasets/{dataset_id}/configuration` | `app.lab` | `update_memory_extraction_dataset_configuration` | oui | `back/app/lab/router.py:659` |
| GET | `/evaluation/memory_extraction/prompt-default` | `app.lab` | `read_memory_extraction_prompt_default` | oui | `back/app/lab/router.py:342` |
| PATCH | `/evaluation/planner/datasets/{dataset_id}/configuration` | `app.lab` | `update_planner_dataset_configuration` | oui | `back/app/lab/router.py:678` |
| GET | `/evaluation/planner/prompt-default` | `app.lab` | `read_planner_prompt_default` | oui | `back/app/lab/router.py:351` |
| GET | `/evaluation/tasks` | `app.lab` | `read_lab_tasks` | oui | `back/app/lab/router.py:242` |
| POST | `/evaluation/tasks` | `app.lab` | `add_lab_task` | oui | `back/app/lab/router.py:253` |
| DELETE | `/evaluation/tasks/{task_id}` | `app.lab` | `remove_lab_task` | oui | `back/app/lab/router.py:268` |
| POST | `/evaluation/tasks/{task_id}/analyze` | `app.lab` | `analyze_task` | oui | `back/app/lab/router.py:292` |
| GET | `/evaluation/tasks/{task_id}/diagnoses` | `app.lab` | `read_task_diagnoses` | oui | `back/app/lab/router.py:279` |
| POST | `/evaluation/topic-classification/datasets/{dataset_id}/cases/from-message-range` | `app.lab` | `import_topic_messages` | oui | `back/app/lab/router.py:621` |
| PATCH | `/evaluation/topic-classification/datasets/{dataset_id}/configuration` | `app.lab` | `update_topic_dataset_configuration` | oui | `back/app/lab/router.py:640` |
| GET | `/evaluation/topic-classification/message-agents` | `app.lab` | `read_topic_message_agents` | oui | `back/app/lab/router.py:567` |
| GET | `/evaluation/topic-classification/message-people` | `app.lab` | `read_topic_message_people` | oui | `back/app/lab/router.py:577` |
| GET | `/evaluation/topic-classification/message-preview` | `app.lab` | `preview_topic_messages` | oui | `back/app/lab/router.py:591` |
| GET | `/evaluation/{mechanism}/candidates` | `app.lab` | `read_mechanism_candidates` | oui | `back/app/lab/router.py:790` |
| DELETE | `/evaluation/{mechanism}/cases/{case_id}` | `app.lab` | `delete_mechanism_case` | oui | `back/app/lab/router.py:912` |
| PATCH | `/evaluation/{mechanism}/cases/{case_id}` | `app.lab` | `update_mechanism_case` | oui | `back/app/lab/router.py:894` |
| POST | `/evaluation/{mechanism}/cases/{case_id}/duplicate` | `app.lab` | `duplicate_mechanism_case` | oui | `back/app/lab/router.py:926` |
| POST | `/evaluation/{mechanism}/cases/{case_id}/generate-expected` | `app.lab` | `generate_mechanism_expected` | oui | `back/app/lab/router.py:968` |
| POST | `/evaluation/{mechanism}/cases/{case_id}/restore-source` | `app.lab` | `restore_mechanism_case` | oui | `back/app/lab/router.py:943` |
| GET | `/evaluation/{mechanism}/datasets` | `app.lab` | `read_mechanism_datasets` | oui | `back/app/lab/router.py:697` |
| POST | `/evaluation/{mechanism}/datasets` | `app.lab` | `create_mechanism_dataset` | oui | `back/app/lab/router.py:712` |
| POST | `/evaluation/{mechanism}/datasets/synthetic` | `app.lab` | `generate_synthetic_dataset` | oui | `back/app/lab/router.py:128` |
| DELETE | `/evaluation/{mechanism}/datasets/{dataset_id}` | `app.lab` | `delete_mechanism_dataset` | oui | `back/app/lab/router.py:741` |
| PATCH | `/evaluation/{mechanism}/datasets/{dataset_id}` | `app.lab` | `update_mechanism_dataset` | oui | `back/app/lab/router.py:723` |
| GET | `/evaluation/{mechanism}/datasets/{dataset_id}/cases` | `app.lab` | `read_mechanism_cases` | oui | `back/app/lab/router.py:754` |
| POST | `/evaluation/{mechanism}/datasets/{dataset_id}/cases` | `app.lab` | `create_mechanism_case` | oui | `back/app/lab/router.py:772` |
| POST | `/evaluation/{mechanism}/datasets/{dataset_id}/cases/from-execution` | `app.lab` | `import_executor_execution_case` | oui | `back/app/lab/router.py:868` |
| POST | `/evaluation/{mechanism}/datasets/{dataset_id}/cases/from-source` | `app.lab` | `import_mechanism_case` | oui | `back/app/lab/router.py:813` |
| POST | `/evaluation/{mechanism}/datasets/{dataset_id}/cases/from-task` | `app.lab` | `import_mechanism_task_case` | oui | `back/app/lab/router.py:843` |
| POST | `/evaluation/{mechanism}/datasets/{dataset_id}/preview` | `app.lab` | `preview_lab_input` | oui | `back/app/lab/router.py:169` |
| GET | `/evaluation/{mechanism}/datasets/{dataset_id}/runs` | `app.lab` | `read_mechanism_runs` | oui | `back/app/lab/router.py:1011` |
| POST | `/evaluation/{mechanism}/datasets/{dataset_id}/runs` | `app.lab` | `start_mechanism_run` | oui | `back/app/lab/router.py:990` |
| GET | `/evaluation/{mechanism}/runs/compare` | `app.lab` | `compare_benchmarks` | oui | `back/app/lab/router.py:94` |
| DELETE | `/evaluation/{mechanism}/runs/{run_id}` | `app.lab` | `delete_mechanism_run` | oui | `back/app/lab/router.py:1039` |
| GET | `/evaluation/{mechanism}/runs/{run_id}` | `app.lab` | `read_mechanism_run` | oui | `back/app/lab/router.py:1027` |
| POST | `/evaluation/{mechanism}/runs/{run_id}/analyze` | `app.lab` | `analyze_mechanism_run` | oui | `back/app/lab/router.py:1053` |
| POST | `/evaluation/{mechanism}/runs/{run_id}/cancel` | `app.lab` | `cancel_mechanism_run` | oui | `back/app/lab/router.py:1071` |
| GET | `/evaluation/{mechanism}/runs/{run_id}/human-review` | `app.lab` | `read_human_review` | oui | `back/app/lab/router.py:143` |
| POST | `/evaluation/{mechanism}/runs/{run_id}/human-review` | `app.lab` | `submit_human_review` | oui | `back/app/lab/router.py:156` |
| GET | `/evaluation/{mechanism}/runs/{run_id}/judge-repeatability` | `app.lab` | `read_judge_repeatability` | oui | `back/app/lab/router.py:117` |
| POST | `/evaluation/{mechanism}/runs/{run_id}/rejudge` | `app.lab` | `rejudge_benchmark` | oui | `back/app/lab/router.py:182` |
| POST | `/evaluation/{mechanism}/runs/{run_id}/resume` | `app.lab` | `resume_benchmark` | oui | `back/app/lab/router.py:195` |
| GET | `/file-share/bridges` | `app.file_share` | `list_bridges` | oui | `back/app/file_share/router.py:92` |
| POST | `/file-share/files` | `app.file_share` | `create_managed_file` | oui | `back/app/file_share/router.py:32` |
| PATCH | `/file-share/files/{file_id}` | `app.file_share` | `rename_file` | oui | `back/app/file_share/router.py:44` |
| GET | `/file-share/files/{file_id}/content` | `app.file_share` | `read_managed_file` | oui | `back/app/file_share/router.py:58` |
| GET | `/file-share/files/{file_id}/thumbnail` | `app.file_share` | `read_managed_file_thumbnail` | oui | `back/app/file_share/router.py:77` |
| GET | `/file-share/indexing` | `app.file_share` | `read_indexing` | oui | `back/app/file_share/router.py:145` |
| POST | `/file-share/indexing` | `app.file_share` | `create_indexing` | oui | `back/app/file_share/router.py:152` |
| POST | `/file-share/indexing/repairs/retry` | `app.file_share` | `retry_index_repairs` | oui | `back/app/file_share/router.py:177` |
| POST | `/file-share/indexing/{run_id}/cancel` | `app.file_share` | `cancel_indexing` | oui | `back/app/file_share/router.py:167` |
| GET | `/file-share/items/{item_id}/resources` | `app.file_share` | `read_item_resources` | oui | `back/app/file_share/router.py:104` |
| GET | `/file-share/items/{item_id}/resources/{entry_id}/content` | `app.file_share` | `read_item_resource_content` | oui | `back/app/file_share/router.py:124` |
| GET | `/file-share/items/{item_id}/resources/{entry_id}/thumbnail` | `app.file_share` | `read_item_resource_thumbnail` | oui | `back/app/file_share/router.py:111` |
| WEBSOCKET | `/gateway/{identifier}/editor/{path:path}` | `app.code` | `editor_ws` | non | `back/app/code/gateway.py:188` |
| GET | `/gateway/{identifier}/launch` | `app.code` | `launch_page` | non | `back/app/code/gateway.py:47` |
| POST | `/gateway/{identifier}/launch` | `app.code` | `launch` | non | `back/app/code/gateway.py:71` |
| GET | `/goals` | `app.goal` | `read_goals` | oui | `back/app/goal/router.py:104` |
| POST | `/goals` | `app.goal` | `create_goal` | oui | `back/app/goal/router.py:272` |
| GET | `/goals/agenda` | `app.goal` | `read_agenda` | oui | `back/app/goal/router.py:215` |
| GET | `/goals/categories` | `app.goal` | `read_categories` | oui | `back/app/goal/router.py:134` |
| POST | `/goals/categories` | `app.goal` | `create_category` | oui | `back/app/goal/router.py:140` |
| DELETE | `/goals/categories/{category_id}` | `app.goal` | `delete_category` | oui | `back/app/goal/router.py:155` |
| PUT | `/goals/categories/{category_id}` | `app.goal` | `update_category` | oui | `back/app/goal/router.py:146` |
| GET | `/goals/process-options` | `app.goal` | `read_cycle_process_options` | oui | `back/app/goal/router.py:229` |
| GET | `/goals/referrers/messenger` | `app.goal` | `search_messenger_referrers` | oui | `back/app/goal/router.py:164` |
| GET | `/goals/runtime-status` | `app.goal` | `read_goal_runtime` | oui | `back/app/goal/router.py:179` |
| GET | `/goals/settings` | `app.goal` | `read_goal_settings` | oui | `back/app/goal/router.py:185` |
| PATCH | `/goals/settings` | `app.goal` | `update_goal_settings` | oui | `back/app/goal/router.py:191` |
| GET | `/goals/tree` | `app.goal` | `read_goal_tree` | oui | `back/app/goal/router.py:208` |
| DELETE | `/goals/{goal_id}` | `app.goal` | `delete_goal` | oui | `back/app/goal/router.py:364` |
| GET | `/goals/{goal_id}` | `app.goal` | `read_goal` | oui | `back/app/goal/router.py:239` |
| PUT | `/goals/{goal_id}` | `app.goal` | `update_goal` | oui | `back/app/goal/router.py:288` |
| POST | `/goals/{goal_id}/complete` | `app.goal` | `complete_goal` | oui | `back/app/goal/router.py:338` |
| GET | `/goals/{goal_id}/cycles` | `app.goal` | `read_goal_cycles` | oui | `back/app/goal/router.py:253` |
| POST | `/goals/{goal_id}/pause` | `app.goal` | `pause_goal` | oui | `back/app/goal/router.py:312` |
| POST | `/goals/{goal_id}/resume` | `app.goal` | `resume_goal` | oui | `back/app/goal/router.py:325` |
| POST | `/goals/{goal_id}/run-now` | `app.goal` | `run_goal_now` | oui | `back/app/goal/router.py:351` |
| GET | `/harness-manager/configuration` | `bridge.harness` | `read_configuration` | oui | `back/bridge/harness/router.py:27` |
| PUT | `/harness-manager/configuration` | `bridge.harness` | `update_configuration` | oui | `back/bridge/harness/router.py:33` |
| GET | `/harness-manager/diagnostics` | `bridge.harness` | `manager_diagnostics` | oui | `back/bridge/harness/router.py:21` |
| POST | `/harness-manager/environment` | `bridge.harness` | `manager_environment` | oui | `back/bridge/harness/router.py:46` |
| POST | `/harness-manager/generate-secret` | `bridge.harness` | `generate_secret` | oui | `back/bridge/harness/router.py:39` |
| POST | `/harness-manager/installation.zip` | `bridge.harness` | `installation_archive` | oui | `back/bridge/harness/router.py:84` |
| GET | `/harness-manager/release` | `bridge.harness` | `release_manifest` | oui | `back/bridge/harness/router.py:72` |
| GET | `/harness-manager/release.zip` | `bridge.harness` | `release_archive` | oui | `back/bridge/harness/router.py:78` |
| GET | `/harness-manager/updates/archive/{digest}.zip` | `bridge.harness` | `update_archive` | non | `back/bridge/harness/router.py:113` |
| GET | `/harness-manager/updates/manifest` | `bridge.harness` | `update_manifest` | non | `back/bridge/harness/router.py:105` |
| DELETE | `/harnesses/agents/{id}` | `app.harnesses` | `select_internal_harness` | oui | `back/app/harnesses/router.py:246` |
| GET | `/harnesses/agents/{id}` | `app.harnesses` | `read_agent_harness` | oui | `back/app/harnesses/router.py:210` |
| PUT | `/harnesses/agents/{id}` | `app.harnesses` | `install_agent_harness` | oui | `back/app/harnesses/router.py:223` |
| POST | `/harnesses/agents/{id}/actions/{action}` | `app.harness` | `run_harness_action` | oui | `back/app/harness/router.py:60` |
| POST | `/harnesses/agents/{id}/actions/{action}` | `app.harnesses` | `run_harness_action` | oui | `back/app/harnesses/router.py:309` |
| GET | `/harnesses/agents/{id}/logs` | `app.harness` | `harness_logs` | oui | `back/app/harness/router.py:74` |
| GET | `/harnesses/agents/{id}/logs` | `app.harnesses` | `harness_logs` | oui | `back/app/harnesses/router.py:338` |
| POST | `/harnesses/agents/{id}/refresh` | `app.harness` | `refresh_harness` | oui | `back/app/harness/router.py:84` |
| GET | `/harnesses/agents/{id}/status` | `app.harness` | `harness_status` | oui | `back/app/harness/router.py:46` |
| GET | `/harnesses/agents/{id}/status` | `app.harnesses` | `harness_status` | oui | `back/app/harnesses/router.py:295` |
| GET | `/harnesses/agents/{id}/task-blockers` | `app.harnesses` | `harness_task_blockers` | oui | `back/app/harnesses/router.py:264` |
| POST | `/harnesses/agents/{id}/task-blockers/terminate-paused` | `app.harnesses` | `terminate_harness_paused_tasks` | oui | `back/app/harnesses/router.py:273` |
| GET | `/harnesses/catalog` | `app.harnesses` | `list_harness_catalogue` | oui | `back/app/harnesses/router.py:129` |
| POST | `/harnesses/catalog` | `app.harnesses` | `create_harness` | oui | `back/app/harnesses/router.py:141` |
| POST | `/harnesses/catalog/probe` | `app.harnesses` | `probe_harness` | oui | `back/app/harnesses/router.py:150` |
| DELETE | `/harnesses/catalog/{harness_id}` | `app.harnesses` | `delete_harness` | oui | `back/app/harnesses/router.py:191` |
| GET | `/harnesses/catalog/{harness_id}` | `app.harnesses` | `read_harness` | oui | `back/app/harnesses/router.py:159` |
| PUT | `/harnesses/catalog/{harness_id}` | `app.harnesses` | `update_harness` | oui | `back/app/harnesses/router.py:172` |
| GET | `/harnesses/execution-configurations` | `app.harnesses` | `read_execution_configurations` | oui | `back/app/harnesses/router.py:59` |
| PUT | `/harnesses/execution-configurations/{provider_code}` | `app.harnesses` | `save_execution_configuration` | oui | `back/app/harnesses/router.py:65` |
| GET | `/harnesses/pipeline-options` | `app.harnesses` | `read_pipeline_options` | oui | `back/app/harnesses/router.py:52` |
| GET | `/harnesses/providers` | `app.harnesses` | `list_harness_providers` | oui | `back/app/harnesses/router.py:106` |
| GET | `/healthz` | `bridge.codex` | `health` | non | `back/bridge/codex/default-agent/server.py:200` |
| GET | `/hermes/configurations` | `bridge.hermes` | `list_hermes_configurations` | oui | `back/bridge/hermes/router.py:66` |
| PUT | `/hermes/configurations/{id}` | `bridge.hermes` | `update_hermes_configuration` | oui | `back/bridge/hermes/router.py:84` |
| GET | `/incidents` | `app.incident` | `read_incidents` | oui | `back/app/incident/router.py:40` |
| DELETE | `/incidents/cleanup` | `app.incident` | `cleanup_incidents` | oui | `back/app/incident/router.py:106` |
| GET | `/incidents/patterns` | `app.incident` | `read_patterns` | oui | `back/app/incident/router.py:66` |
| PATCH | `/incidents/patterns/{pattern_id}` | `app.incident` | `patch_pattern` | oui | `back/app/incident/router.py:124` |
| GET | `/incidents/recent` | `app.incident` | `read_recent_incidents` | oui | `back/app/incident/router.py:90` |
| GET | `/incidents/{incident_id}` | `app.incident` | `read_incident` | oui | `back/app/incident/router.py:115` |
| GET | `/internal/agents` | `app.process` | `native_execution_agents` | oui | `back/app/process/native_router.py:270` |
| POST | `/internal/call-targets` | `app.process` | `native_call_targets` | oui | `back/app/process/native_router.py:263` |
| GET | `/internal/decision-models` | `app.process` | `native_decision_models` | oui | `back/app/process/native_router.py:165` |
| GET | `/internal/definitions` | `app.process` | `native_list_definitions` | oui | `back/app/process/native_router.py:277` |
| POST | `/internal/definitions` | `app.process` | `native_create_definition` | oui | `back/app/process/native_router.py:284` |
| GET | `/internal/definitions/{code}` | `app.process` | `native_read_definition` | oui | `back/app/process/native_router.py:299` |
| PUT | `/internal/definitions/{code}` | `app.process` | `native_update_definition` | oui | `back/app/process/native_router.py:354` |
| POST | `/internal/definitions/{code}/archive` | `app.process` | `native_archive_definition` | oui | `back/app/process/native_router.py:408` |
| GET | `/internal/definitions/{code}/collaborations` | `app.process` | `native_read_collaborations` | oui | `back/app/process/native_router.py:306` |
| PATCH | `/internal/definitions/{code}/collaborations/{identity}` | `app.process` | `native_update_collaboration` | oui | `back/app/process/native_router.py:313` |
| GET | `/internal/definitions/{code}/history` | `app.process` | `native_definition_history` | oui | `back/app/process/native_router.py:363` |
| DELETE | `/internal/definitions/{code}/history/{revision}` | `app.process` | `native_delete_revision` | oui | `back/app/process/native_router.py:385` |
| GET | `/internal/definitions/{code}/history/{revision}` | `app.process` | `native_history_detail` | oui | `back/app/process/native_router.py:370` |
| PATCH | `/internal/definitions/{code}/owner` | `app.process` | `native_transfer_owner` | oui | `back/app/process/native_router.py:320` |
| POST | `/internal/definitions/{code}/restore` | `app.process` | `native_restore_definition` | oui | `back/app/process/native_router.py:377` |
| POST | `/internal/definitions/{code}/runs` | `app.process` | `native_launch` | oui | `back/app/process/native_router.py:417` |
| GET | `/internal/definitions/{code}/sharing` | `app.process` | `native_sharing` | oui | `back/app/process/native_router.py:392` |
| PUT | `/internal/definitions/{code}/sharing` | `app.process` | `native_update_sharing` | oui | `back/app/process/native_router.py:400` |
| GET | `/internal/humans` | `app.process` | `native_human_options` | oui | `back/app/process/native_router.py:156` |
| GET | `/internal/llm-profiles` | `app.process` | `native_llm_profiles` | oui | `back/app/process/native_router.py:172` |
| GET | `/internal/owner-options` | `app.process` | `native_owner_options` | oui | `back/app/process/native_router.py:189` |
| GET | `/internal/resource-options` | `app.process` | `native_resource_options` | oui | `back/app/process/native_router.py:341` |
| GET | `/internal/resource-preview` | `app.process` | `native_resource_preview` | oui | `back/app/process/native_router.py:328` |
| GET | `/internal/runs` | `app.process` | `native_run_list` | oui | `back/app/process/native_router.py:429` |
| GET | `/internal/runs/{identity}` | `app.process` | `native_inspect_run` | oui | `back/app/process/native_router.py:437` |
| GET | `/internal/runs/{identity}/activities/{node_key}` | `app.process` | `native_activity_occurrences` | oui | `back/app/process/native_router.py:564` |
| POST | `/internal/runs/{identity}/cancel` | `app.process` | `native_cancel` | oui | `back/app/process/native_router.py:601` |
| GET | `/internal/runs/{identity}/children` | `app.process` | `native_run_children` | oui | `back/app/process/native_router.py:572` |
| POST | `/internal/runs/{identity}/control` | `app.process` | `native_control` | oui | `back/app/process/native_router.py:586` |
| POST | `/internal/runs/{identity}/events` | `app.process` | `native_signal` | oui | `back/app/process/native_router.py:594` |
| GET | `/internal/runs/{identity}/files/{file_id}` | `app.process` | `native_run_file` | oui | `back/app/process/native_router.py:482` |
| PATCH | `/internal/runs/{identity}/files/{file_id}` | `app.process` | `native_rename_run_file` | oui | `back/app/process/native_router.py:474` |
| PATCH | `/internal/runs/{identity}/inputs` | `app.process` | `native_contribute_inputs` | oui | `back/app/process/native_router.py:456` |
| GET | `/internal/runs/{identity}/inputs/provenance` | `app.process` | `native_input_provenance` | oui | `back/app/process/native_router.py:507` |
| POST | `/internal/runs/{identity}/inputs/{name}/file` | `app.process` | `native_upload_input` | oui | `back/app/process/native_router.py:465` |
| GET | `/internal/runs/{identity}/metrics` | `app.process` | `native_metrics` | oui | `back/app/process/native_router.py:579` |
| GET | `/internal/runs/{identity}/nodes/{node_identity}` | `app.process` | `native_inspect_node` | oui | `back/app/process/native_router.py:449` |
| POST | `/internal/runs/{identity}/retry` | `app.process` | `native_retry` | oui | `back/app/process/native_router.py:617` |
| GET | `/internal/runs/{identity}/variables/content` | `app.process` | `native_variable_content` | oui | `back/app/process/native_router.py:543` |
| GET | `/internal/runs/{identity}/variables/history` | `app.process` | `native_variable_history` | oui | `back/app/process/native_router.py:520` |
| GET | `/internal/runs/{identity}/variables/resource` | `app.process` | `native_variable_resource` | oui | `back/app/process/native_router.py:495` |
| GET | `/internal/runs/{identity}/variables/thumbnail` | `app.process` | `native_variable_thumbnail` | oui | `back/app/process/native_router.py:529` |
| GET | `/internal/sharing-options` | `app.process` | `native_sharing_options` | oui | `back/app/process/native_router.py:178` |
| POST | `/internal/simulate` | `app.process` | `native_simulate_definition` | oui | `back/app/process/native_router.py:237` |
| POST | `/internal/validate` | `app.process` | `native_validate_definition` | oui | `back/app/process/native_router.py:198` |
| POST | `/janus/openai/chat/completions` | `app.agent` | `janus_chat_completions` | oui | `back/app/agent/openai_router.py:179` |
| GET | `/janus/openai/models` | `app.agent` | `get_janus_models` | oui | `back/app/agent/openai_router.py:163` |
| POST | `/llm-budget/grants/{user_id}` | `app.llm` | `grant_credit` | oui | `back/app/llm/budget_router.py:227` |
| GET | `/llm-budget/managed` | `app.llm` | `managed_budgets` | oui | `back/app/llm/budget_router.py:120` |
| GET | `/llm-budget/me` | `app.llm` | `my_budget` | oui | `back/app/llm/budget_router.py:109` |
| PUT | `/llm-budget/policies/{user_id}` | `app.llm` | `set_policy` | oui | `back/app/llm/budget_router.py:149` |
| POST | `/llm-budget/requests` | `app.llm` | `request_credit` | oui | `back/app/llm/budget_router.py:171` |
| POST | `/llm-budget/requests/{request_id}/review` | `app.llm` | `review_request` | oui | `back/app/llm/budget_router.py:236` |
| GET | `/llm-calls` | `app.llm` | `read_calls` | oui | `back/app/llm/call_router.py:484` |
| DELETE | `/llm-calls/cleanup` | `app.llm` | `cleanup_calls` | oui | `back/app/llm/call_router.py:560` |
| GET | `/llm-calls/history` | `app.llm` | `read_call_history` | oui | `back/app/llm/call_router.py:531` |
| GET | `/llm-calls/retention/preview` | `app.llm` | `preview_call_retention` | oui | `back/app/llm/call_router.py:569` |
| GET | `/llm-calls/running` | `app.llm` | `read_running_calls` | oui | `back/app/llm/call_router.py:511` |
| DELETE | `/llm-calls/{call_id}` | `app.llm` | `delete_call` | oui | `back/app/llm/call_router.py:593` |
| GET | `/llm-calls/{call_id}` | `app.llm` | `read_call` | oui | `back/app/llm/call_router.py:612` |
| POST | `/llm-calls/{call_id}/stop` | `app.llm` | `stop_llm_call` | oui | `back/app/llm/call_router.py:578` |
| GET | `/llm-profiles` | `app.llm` | `list_profiles` | oui | `back/app/llm/profile_router.py:68` |
| POST | `/llm-profiles` | `app.llm` | `create_profile` | oui | `back/app/llm/profile_router.py:101` |
| PUT | `/llm-profiles/default-fallback` | `app.llm` | `set_default_fallback_profile` | oui | `back/app/llm/profile_router.py:80` |
| DELETE | `/llm-profiles/{profile_id}` | `app.llm` | `delete_profile` | oui | `back/app/llm/profile_router.py:132` |
| GET | `/llm-profiles/{profile_id}` | `app.llm` | `get_profile` | oui | `back/app/llm/profile_router.py:91` |
| PUT | `/llm-profiles/{profile_id}` | `app.llm` | `update_profile` | oui | `back/app/llm/profile_router.py:113` |
| POST | `/llm-profiles/{profile_id}/use` | `app.llm` | `use_profile` | oui | `back/app/llm/profile_router.py:147` |
| GET | `/llm-providers` | `app.llm` | `list_providers` | oui | `back/app/llm/provider_router.py:257` |
| POST | `/llm-providers` | `app.llm` | `create_provider` | oui | `back/app/llm/provider_router.py:265` |
| GET | `/llm-providers/catalog` | `app.llm` | `get_provider_catalog` | oui | `back/app/llm/provider_router.py:279` |
| PUT | `/llm-providers/catalog/{catalog_code}` | `app.llm` | `configure_catalog_provider` | oui | `back/app/llm/provider_router.py:320` |
| GET | `/llm-providers/catalog/{catalog_code}/resources` | `app.llm` | `list_catalog_resources` | oui | `back/app/llm/provider_router.py:286` |
| POST | `/llm-providers/fetch-pricing` | `app.llm` | `fetch_pricing` | oui | `back/app/llm/provider_router.py:150` |
| GET | `/llm-providers/llms` | `app.llm` | `list_llms` | oui | `back/app/llm/provider_router.py:111` |
| POST | `/llm-providers/llms` | `app.llm` | `create_llm` | oui | `back/app/llm/provider_router.py:123` |
| DELETE | `/llm-providers/llms/{llm_id}` | `app.llm` | `delete_llm` | oui | `back/app/llm/provider_router.py:238` |
| GET | `/llm-providers/llms/{llm_id}` | `app.llm` | `get_llm` | oui | `back/app/llm/provider_router.py:190` |
| PUT | `/llm-providers/llms/{llm_id}` | `app.llm` | `update_llm` | oui | `back/app/llm/provider_router.py:205` |
| POST | `/llm-providers/test` | `app.llm` | `test_provider_connection` | oui | `back/app/llm/provider_router.py:337` |
| DELETE | `/llm-providers/{provider_id}` | `app.llm` | `delete_provider` | oui | `back/app/llm/provider_router.py:531` |
| GET | `/llm-providers/{provider_id}` | `app.llm` | `get_provider` | oui | `back/app/llm/provider_router.py:488` |
| PUT | `/llm-providers/{provider_id}` | `app.llm` | `update_provider` | oui | `back/app/llm/provider_router.py:507` |
| GET | `/llm-providers/{provider_id}/models` | `app.llm` | `list_provider_models` | oui | `back/app/llm/provider_router.py:546` |
| POST | `/llm-providers/{provider_id}/models/delete` | `app.llm` | `delete_model` | oui | `back/app/llm/provider_router.py:720` |
| POST | `/llm-providers/{provider_id}/models/pull` | `app.llm` | `pull_model` | oui | `back/app/llm/provider_router.py:681` |
| DELETE | `/llm-providers/{provider_id}/oauth` | `app.llm` | `disconnect_provider_authentication` | oui | `back/app/llm/provider_router.py:454` |
| POST | `/llm-providers/{provider_id}/oauth/device` | `app.llm` | `start_provider_device_login` | oui | `back/app/llm/provider_router.py:392` |
| POST | `/llm-providers/{provider_id}/oauth/device/poll` | `app.llm` | `poll_provider_device_login` | oui | `back/app/llm/provider_router.py:422` |
| GET | `/llm-providers/{provider_id}/quota` | `app.llm` | `get_provider_quota` | oui | `back/app/llm/provider_router.py:473` |
| GET | `/llm-providers/{provider_id}/resources` | `app.llm` | `list_provider_resources` | oui | `back/app/llm/provider_router.py:598` |
| GET | `/llm-providers/{provider_id}/transcription-models` | `app.llm` | `list_provider_transcription_models` | oui | `back/app/llm/provider_router.py:644` |
| POST | `/llm/anthropic/v1/messages` | `app.llm` | `anthropic_messages` | non | `back/app/llm/anthropic_router.py:286` |
| POST | `/llm/anthropic/v1/messages/count_tokens` | `app.llm` | `anthropic_count_tokens` | non | `back/app/llm/anthropic_router.py:249` |
| GET | `/llm/anthropic/v1/models` | `app.llm` | `anthropic_models` | non | `back/app/llm/anthropic_router.py:207` |
| GET | `/llm/me/native-voices` | `app.llm` | `get_native_voices` | oui | `back/app/llm/personal_router.py:160` |
| GET | `/llm/me/options` | `app.llm` | `get_options` | oui | `back/app/llm/personal_router.py:57` |
| GET | `/llm/me/preferences` | `app.llm` | `get_preferences` | oui | `back/app/llm/personal_router.py:42` |
| PUT | `/llm/me/preferences` | `app.llm` | `put_preferences` | oui | `back/app/llm/personal_router.py:48` |
| POST | `/llm/me/speech` | `app.llm` | `speech` | oui | `back/app/llm/personal_router.py:135` |
| POST | `/llm/me/transcription` | `app.llm` | `transcribe` | oui | `back/app/llm/personal_router.py:96` |
| POST | `/llm/openai/chat/completions` | `app.llm` | `llm_completion` | non | `back/app/llm/call_router.py:211` |
| POST | `/llm/openai/inferences` | `app.llm` | `create_inference` | non | `back/app/llm/call_router.py:122` |
| GET | `/llm/openai/inferences/{inference_id}` | `app.llm` | `get_inference` | non | `back/app/llm/call_router.py:148` |
| POST | `/llm/openai/inferences/{inference_id}/commands` | `app.llm` | `command_inference` | non | `back/app/llm/call_router.py:154` |
| GET | `/llm/openai/inferences/{inference_id}/events` | `app.llm` | `inference_events` | non | `back/app/llm/call_router.py:168` |
| GET | `/llm/openai/models` | `app.llm` | `llm_models` | non | `back/app/llm/call_router.py:191` |
| POST | `/llm/openai/responses` | `app.llm` | `llm_responses` | non | `back/app/llm/call_router.py:358` |
| POST | `/llm/openai/responses/compact` | `app.llm` | `llm_responses` | non | `back/app/llm/call_router.py:358` |
| GET | `/llm/openai/runs/{agent_run_id}/usage` | `app.llm` | `llm_run_usage` | non | `back/app/llm/call_router.py:466` |
| GET | `/llm/users/{user_id}/preferences` | `app.llm` | `get_user_preferences` | oui | `back/app/llm/personal_router.py:79` |
| PUT | `/llm/users/{user_id}/preferences` | `app.llm` | `put_user_preferences` | oui | `back/app/llm/personal_router.py:86` |
| GET | `/mail/approvers` | `bridge.mail` | `list_mail_approvers` | oui | `back/bridge/mail/router.py:172` |
| GET | `/mail/browser/message` | `bridge.mail` | `read_browser_message` | oui | `back/bridge/mail/router.py:39` |
| GET | `/mail/connections/{connection_id}/mailboxes` | `bridge.mail` | `list_connection_mailboxes` | oui | `back/bridge/mail/router.py:271` |
| POST | `/mail/connections/{connection_id}/test` | `bridge.mail` | `test_connection` | oui | `back/bridge/mail/router.py:245` |
| GET | `/mail/inbound` | `bridge.mail` | `list_inbound_mail` | oui | `back/bridge/mail/router.py:70` |
| GET | `/mail/inbound/{receipt_id}` | `bridge.mail` | `read_inbound_mail` | oui | `back/bridge/mail/router.py:87` |
| GET | `/mail/outbound` | `bridge.mail` | `list_outbound_mail` | oui | `back/bridge/mail/router.py:136` |
| GET | `/mail/outbound/agents` | `bridge.mail` | `list_outbound_mail_agents` | oui | `back/bridge/mail/router.py:159` |
| GET | `/mail/outbound/{delivery_id}` | `bridge.mail` | `read_outbound_mail` | oui | `back/bridge/mail/router.py:178` |
| POST | `/mail/outbound/{delivery_id}/approve` | `bridge.mail` | `approve_outbound_mail` | oui | `back/bridge/mail/router.py:195` |
| POST | `/mail/outbound/{delivery_id}/reject` | `bridge.mail` | `reject_outbound_mail` | oui | `back/bridge/mail/router.py:220` |
| GET | `/mail/status` | `bridge.mail` | `read_mail_status` | oui | `back/bridge/mail/router.py:125` |
| POST | `/mcp/{identifier}` | `app.harnesses` | `mcp` | non | `back/app/harnesses/runtime_web.py:101` |
| POST | `/media` | `app.file_share` | `prepare_media` | oui | `back/app/file_share/media_router.py:39` |
| DELETE | `/media/{identifier}` | `app.file_share` | `release_media` | oui | `back/app/file_share/media_router.py:117` |
| GET | `/memory/agenda` | `app.memory` | `read_memory_agenda` | oui | `back/app/memory/router.py:57` |
| POST | `/memory/browse` | `app.memory` | `browse_memory` | oui | `back/app/memory/router.py:308` |
| GET | `/memory/duplicates/preview` | `app.memory` | `estimate_memory_duplicates` | oui | `back/app/memory/router.py:236` |
| GET | `/memory/filter-options` | `app.memory` | `read_memory_filter_options` | oui | `back/app/memory/router.py:351` |
| GET | `/memory/findings` | `app.memory` | `list_memory_findings` | oui | `back/app/memory/router.py:258` |
| POST | `/memory/findings/{finding_id}/apply` | `app.memory` | `apply_memory_finding` | oui | `back/app/memory/router.py:277` |
| POST | `/memory/findings/{finding_id}/dismiss` | `app.memory` | `dismiss_memory_finding` | oui | `back/app/memory/router.py:295` |
| POST | `/memory/graph/expand` | `app.memory` | `expand_memory_graph_node` | oui | `back/app/memory/router.py:416` |
| POST | `/memory/graph/roots` | `app.memory` | `list_memory_graph_roots` | oui | `back/app/memory/router.py:379` |
| POST | `/memory/graph/state` | `app.memory` | `write_memory_graph_state` | oui | `back/app/memory/router.py:407` |
| POST | `/memory/graph/state/read` | `app.memory` | `read_memory_graph_state` | oui | `back/app/memory/router.py:398` |
| POST | `/memory/items` | `app.memory` | `create_memory_item` | oui | `back/app/memory/router.py:150` |
| DELETE | `/memory/items/{item_id}` | `app.memory` | `forget_memory_item` | oui | `back/app/memory/router.py:518` |
| GET | `/memory/items/{item_id}` | `app.memory` | `get_memory_item` | oui | `back/app/memory/router.py:447` |
| PUT | `/memory/items/{item_id}` | `app.memory` | `update_memory_item` | oui | `back/app/memory/router.py:495` |
| GET | `/memory/items/{item_id}/links` | `app.memory` | `list_memory_links` | oui | `back/app/memory/router.py:674` |
| GET | `/memory/items/{item_id}/revisions` | `app.memory` | `list_memory_revisions` | oui | `back/app/memory/router.py:480` |
| GET | `/memory/link-reconciliation` | `app.memory` | `read_link_reconciliation_status` | oui | `back/app/memory/router.py:189` |
| POST | `/memory/link-reconciliation` | `app.memory` | `launch_link_reconciliation` | oui | `back/app/memory/router.py:201` |
| POST | `/memory/links` | `app.memory` | `create_memory_link` | oui | `back/app/memory/router.py:656` |
| GET | `/memory/metrics` | `app.memory` | `read_memory_metrics` | oui | `back/app/memory/router.py:171` |
| POST | `/memory/provider/remember` | `bridge.hermes` | `hermes_provider_remember` | non | `back/bridge/hermes/router.py:151` |
| POST | `/memory/provider/search` | `bridge.hermes` | `hermes_provider_search` | non | `back/bridge/hermes/router.py:127` |
| POST | `/memory/recall` | `app.memory` | `recall_memory` | oui | `back/app/memory/router.py:367` |
| GET | `/memory/recent` | `app.memory` | `read_recent_memories` | oui | `back/app/memory/router.py:109` |
| GET | `/memory/retention/preview` | `app.memory` | `estimate_memory_retention` | oui | `back/app/memory/router.py:219` |
| POST | `/memory/search` | `app.memory` | `search_memory` | oui | `back/app/memory/router.py:339` |
| GET | `/memory/temporal/defaults` | `app.memory` | `temporal_defaults` | oui | `back/app/memory/router.py:72` |
| GET | `/messenger/bridges` | `app.messenger` | `list_messenger_bridges` | oui | `back/app/messenger/router.py:23` |
| GET | `/messenger/channels` | `app.messenger` | `list_enabled_messenger_channels` | oui | `back/app/messenger/router.py:73` |
| POST | `/messenger/configuration/test` | `app.messenger` | `test_messenger_configuration` | oui | `back/app/messenger/router.py:34` |
| GET | `/messenger/users` | `app.messenger` | `search_messenger_users` | oui | `back/app/messenger/router.py:46` |
| GET | `/metrics` | `app.process` | `read_metrics` | oui | `back/app/process/router.py:481` |
| POST | `/multimedia/callback/{run_id}/{token}` | `app.multimedia` | `acknowledge_callback` | non | `back/app/multimedia/router.py:57` |
| GET | `/multimedia/runs/{run_id}/deliveries` | `app.multimedia` | `list_deliveries` | oui | `back/app/multimedia/router.py:32` |
| POST | `/multimedia/runs/{run_id}/deliveries/{receipt_id}/resolve` | `app.multimedia` | `resolve_delivery` | oui | `back/app/multimedia/router.py:44` |
| GET | `/n8n/settings` | `bridge.n8n` | `read_settings` | oui | `back/bridge/n8n/router.py:14` |
| POST | `/n8n/test` | `bridge.n8n` | `check_connection` | oui | `back/bridge/n8n/router.py:20` |
| GET | `/onboarding/overview` | `app.onboarding` | `get_onboarding_overview` | oui | `back/app/onboarding/router.py:26` |
| GET | `/operations` | `app.process` | `read_process_operations` | oui | `back/app/process/router.py:155` |
| GET | `/params` | `core.params` | `read_params` | oui | `back/core/params/router.py:48` |
| PUT | `/params/{name}` | `core.params` | `update_param` | oui | `back/core/params/router.py:105` |
| GET | `/permissions` | `app.messenger` | `list_permissions` | oui | `back/app/messenger/permission_router.py:18` |
| DELETE | `/permissions/{permission_id}` | `app.messenger` | `delete_permission` | oui | `back/app/messenger/permission_router.py:67` |
| PUT | `/permissions/{permission_id}` | `app.messenger` | `change_permission` | oui | `back/app/messenger/permission_router.py:41` |
| POST | `/permissions/{permission_id}/answer` | `app.messenger` | `answer_request` | oui | `back/app/messenger/permission_router.py:54` |
| GET | `/plugins` | `app.plugin` | `list_plugins` | oui | `back/app/plugin/router.py:28` |
| GET | `/plugins/assets/{digest}/{code}.mjs` | `app.plugin` | `executable_asset` | non | `back/app/plugin/router.py:87` |
| GET | `/plugins/catalog` | `app.plugin` | `list_plugin_catalogue` | oui | `back/app/plugin/router.py:56` |
| GET | `/plugins/catalog/{digest}` | `app.plugin` | `download_plugin_catalogue_archive` | oui | `back/app/plugin/router.py:66` |
| POST | `/plugins/install` | `app.plugin` | `install_plugin` | oui | `back/app/plugin/router.py:41` |
| POST | `/plugins/preview` | `app.plugin` | `inspect_plugin` | oui | `back/app/plugin/router.py:34` |
| GET | `/plugins/{code}` | `app.plugin` | `get_plugin` | oui | `back/app/plugin/router.py:78` |
| GET | `/plugins/{code}/templates/{template_code}` | `app.plugin` | `download_plugin_data_template` | oui | `back/app/plugin/router.py:96` |
| POST | `/plugins/{code}/{version}/{operation}` | `app.plugin` | `change_plugin_state` | oui | `back/app/plugin/router.py:110` |
| POST | `/process-campaigns` | `app.lab` | `lab_process_campaign_start` | oui | `back/app/lab/process_evaluation_router.py:120` |
| POST | `/process-campaigns/datasets` | `app.lab` | `lab_process_dataset_create` | oui | `back/app/lab/process_evaluation_router.py:72` |
| POST | `/process-campaigns/datasets/generate` | `app.lab` | `lab_process_dataset_generate` | oui | `back/app/lab/process_evaluation_router.py:81` |
| GET | `/process-campaigns/datasets/{identity}` | `app.lab` | `lab_process_dataset_read` | oui | `back/app/lab/process_evaluation_router.py:92` |
| GET | `/process-campaigns/tests` | `app.lab` | `lab_process_editor_tests` | oui | `back/app/lab/process_evaluation_router.py:101` |
| POST | `/process-campaigns/tests` | `app.lab` | `lab_process_link_test` | oui | `back/app/lab/process_evaluation_router.py:111` |
| GET | `/process-campaigns/{identity}` | `app.lab` | `lab_process_campaign_get` | oui | `back/app/lab/process_evaluation_router.py:130` |
| POST | `/process-campaigns/{identity}/cancel` | `app.lab` | `lab_process_campaign_cancel` | oui | `back/app/lab/process_evaluation_router.py:139` |
| POST | `/profile/anthropic/v1/messages` | `app.llm` | `anthropic_messages` | non | `back/app/llm/anthropic_router.py:286` |
| POST | `/profile/anthropic/v1/messages/count_tokens` | `app.llm` | `anthropic_count_tokens` | non | `back/app/llm/anthropic_router.py:249` |
| GET | `/profile/anthropic/v1/models` | `app.llm` | `anthropic_models` | non | `back/app/llm/anthropic_router.py:207` |
| POST | `/profile/decisions` | `app.llm` | `decisions` | non | `back/app/llm/profile_inference_router.py:55` |
| GET | `/profile/models` | `app.llm` | `models` | non | `back/app/llm/profile_inference_router.py:29` |
| POST | `/profile/openai/chat/completions` | `app.llm` | `llm_completion` | non | `back/app/llm/call_router.py:211` |
| POST | `/profile/openai/embeddings` | `app.llm` | `embeddings` | non | `back/app/llm/profile_inference_router.py:36` |
| GET | `/profile/openai/models` | `app.llm` | `llm_models` | non | `back/app/llm/call_router.py:191` |
| POST | `/profile/openai/responses` | `app.llm` | `llm_responses` | non | `back/app/llm/call_router.py:358` |
| POST | `/profile/openai/responses/compact` | `app.llm` | `llm_responses` | non | `back/app/llm/call_router.py:358` |
| GET | `/retention/preview` | `app.process` | `preview_retention` | oui | `back/app/process/router.py:120` |
| GET | `/runs` | `app.process` | `read_runs` | oui | `back/app/process/router.py:286` |
| POST | `/runs` | `app.process` | `create_run` | oui | `back/app/process/router.py:237` |
| DELETE | `/runs/{run_id}` | `app.process` | `delete_run` | oui | `back/app/process/router.py:341` |
| GET | `/runs/{run_id}` | `app.process` | `read_run` | oui | `back/app/process/router.py:331` |
| POST | `/runs/{run_id}/analyze` | `app.process` | `analyze_run` | oui | `back/app/process/router.py:368` |
| POST | `/runs/{run_id}/cancel` | `app.process` | `cancel_run` | oui | `back/app/process/router.py:378` |
| POST | `/runs/{run_id}/events` | `app.process` | `receive_event` | non | `back/app/process/router.py:411` |
| GET | `/runs/{run_id}/export` | `app.process` | `export_process_run` | oui | `back/app/process/router.py:127` |
| GET | `/runs/{run_id}/files/{file_id}` | `app.process` | `download_run_file` | non | `back/app/process/router.py:425` |
| POST | `/runs/{run_id}/refresh` | `app.process` | `refresh_run` | oui | `back/app/process/router.py:353` |
| POST | `/runs/{run_id}/retry` | `app.process` | `retry_run` | oui | `back/app/process/router.py:391` |
| POST | `/runtime-agents/{id}/sync-skills` | `app.harness` | `sync_harness_skills` | oui | `back/app/harness/router.py:99` |
| POST | `/runtime-authorizations` | `app.services` | `request_action` | non | `back/app/services/runtime_authorization_router.py:47` |
| GET | `/runtime-authorizations/context` | `app.services` | `context_status` | non | `back/app/services/runtime_authorization_router.py:75` |
| POST | `/runtime-authorizations/receipt` | `app.services` | `action_receipt` | non | `back/app/services/runtime_authorization_router.py:96` |
| GET | `/runtime-authorizations/{identifier}` | `app.services` | `action_status` | non | `back/app/services/runtime_authorization_router.py:84` |
| GET | `/services` | `app.process` | `read_process_tools` | oui | `back/app/process/router.py:140` |
| GET | `/services` | `app.services` | `list_services` | oui | `back/app/services/router.py:110` |
| POST | `/services` | `app.services` | `create_service` | oui | `back/app/services/router.py:226` |
| GET | `/services/agents/{agent_id}/mcp-tools` | `app.services` | `list_agent_mcp_tools` | oui | `back/app/services/router.py:132` |
| GET | `/services/agents/{agent_id}/permissions` | `app.services` | `read_agent_permission_catalog` | oui | `back/app/services/router.py:141` |
| GET | `/services/capabilities` | `app.services` | `list_supported_capabilities` | oui | `back/app/services/router.py:62` |
| GET | `/services/catalog` | `app.services` | `service_catalogue` | oui | `back/app/services/router.py:50` |
| POST | `/services/catalog/refresh` | `app.services` | `refresh_service_catalogue` | oui | `back/app/services/router.py:56` |
| POST | `/services/import` | `app.services` | `import_service` | oui | `back/app/services/router.py:387` |
| POST | `/services/mcp-candidates` | `app.services` | `prepare_mcp_candidate` | oui | `back/app/services/router.py:72` |
| POST | `/services/test-mcp` | `app.services` | `test_mcp_connection` | oui | `back/app/services/router.py:154` |
| GET | `/services/tool-inventory` | `app.services` | `list_tool_inventory` | oui | `back/app/services/router.py:121` |
| GET | `/services/{service_code}/health` | `app.process` | `read_process_tool_health` | oui | `back/app/process/router.py:146` |
| DELETE | `/services/{service_id}` | `app.services` | `delete_service` | oui | `back/app/services/router.py:344` |
| GET | `/services/{service_id}` | `app.services` | `get_service` | oui | `back/app/services/router.py:174` |
| PUT | `/services/{service_id}` | `app.services` | `update_service` | oui | `back/app/services/router.py:242` |
| GET | `/services/{service_id}/conversation-tools` | `app.services` | `read_conversation_tools` | oui | `back/app/services/router.py:290` |
| PATCH | `/services/{service_id}/conversation-tools` | `app.services` | `update_conversation_tool` | oui | `back/app/services/router.py:316` |
| POST | `/services/{service_id}/conversation-tools/discover` | `app.services` | `discover_conversation_tools` | oui | `back/app/services/router.py:297` |
| GET | `/services/{service_id}/deletion-impact` | `app.services` | `service_deletion_impact` | oui | `back/app/services/router.py:332` |
| GET | `/services/{service_id}/export` | `app.services` | `export_service` | oui | `back/app/services/router.py:361` |
| POST | `/services/{service_id}/generate-skill` | `app.services` | `request_service_skill` | oui | `back/app/services/router.py:269` |
| GET | `/services/{service_id}/global-params` | `app.services` | `get_global_params` | oui | `back/app/services/router.py:186` |
| PUT | `/services/{service_id}/global-params` | `app.services` | `update_global_params` | oui | `back/app/services/router.py:203` |
| GET | `/skills` | `app.skill` | `list_skills` | oui | `back/app/skill/router.py:159` |
| POST | `/skills` | `app.skill` | `create_skill` | oui | `back/app/skill/router.py:422` |
| GET | `/skills/agents` | `app.skill` | `list_skill_agents` | oui | `back/app/skill/router.py:295` |
| GET | `/skills/authorizations` | `app.skill` | `list_skill_authorizations` | oui | `back/app/skill/router.py:310` |
| GET | `/skills/categories` | `app.skill` | `list_skill_categories` | oui | `back/app/skill/router.py:334` |
| POST | `/skills/categories` | `app.skill` | `create_skill_category` | oui | `back/app/skill/router.py:347` |
| DELETE | `/skills/categories/{category_id}` | `app.skill` | `delete_skill_category` | oui | `back/app/skill/router.py:377` |
| PUT | `/skills/categories/{category_id}` | `app.skill` | `update_skill_category` | oui | `back/app/skill/router.py:358` |
| PUT | `/skills/categories/{category_id}/authorization/agents/{agent_id}` | `app.skill` | `update_category_authorization` | oui | `back/app/skill/router.py:394` |
| POST | `/skills/import` | `app.skill` | `import_skill` | oui | `back/app/skill/router.py:276` |
| GET | `/skills/personal` | `app.skill` | `list_personal_skills` | oui | `back/app/skill/router.py:165` |
| DELETE | `/skills/personal/{skill_id}` | `app.skill` | `delete_personal_skill` | oui | `back/app/skill/router.py:255` |
| GET | `/skills/personal/{skill_id}` | `app.skill` | `get_personal_skill` | oui | `back/app/skill/router.py:183` |
| PUT | `/skills/personal/{skill_id}` | `app.skill` | `rename_personal_skill` | oui | `back/app/skill/router.py:224` |
| GET | `/skills/personal/{skill_id}/content` | `app.skill` | `get_personal_skill_content` | oui | `back/app/skill/router.py:199` |
| PUT | `/skills/personal/{skill_id}/content` | `app.skill` | `write_personal_skill` | oui | `back/app/skill/router.py:213` |
| PUT | `/skills/personal/{skill_id}/enabled` | `app.skill` | `enable_personal_skill` | oui | `back/app/skill/router.py:233` |
| POST | `/skills/personal/{skill_id}/owner` | `app.skill` | `transfer_personal_skill` | oui | `back/app/skill/router.py:243` |
| POST | `/skills/rescan` | `app.skill` | `rescan_skills` | oui | `back/app/skill/router.py:264` |
| DELETE | `/skills/{skill_id}` | `app.skill` | `delete_skill` | oui | `back/app/skill/router.py:467` |
| GET | `/skills/{skill_id}` | `app.skill` | `get_skill` | oui | `back/app/skill/router.py:433` |
| PUT | `/skills/{skill_id}` | `app.skill` | `update_skill` | oui | `back/app/skill/router.py:439` |
| POST | `/skills/{skill_id}/assign-ownership` | `app.skill` | `assign_skill_ownership` | oui | `back/app/skill/router.py:114` |
| PUT | `/skills/{skill_id}/authorization/agents/{agent_id}` | `app.skill` | `update_agent_authorization` | oui | `back/app/skill/router.py:528` |
| PUT | `/skills/{skill_id}/authorization/global` | `app.skill` | `update_global_authorization` | oui | `back/app/skill/router.py:503` |
| PUT | `/skills/{skill_id}/category` | `app.skill` | `assign_skill_category` | oui | `back/app/skill/router.py:480` |
| GET | `/skills/{skill_id}/content` | `app.skill` | `read_skill_file` | oui | `back/app/skill/router.py:582` |
| GET | `/skills/{skill_id}/download` | `app.skill` | `download_skill` | oui | `back/app/skill/router.py:556` |
| PUT | `/skills/{skill_id}/enabled` | `app.skill` | `enable_generic_skill` | oui | `back/app/skill/router.py:455` |
| GET | `/skills/{skill_id}/file` | `app.skill` | `download_skill_file` | oui | `back/app/skill/router.py:594` |
| GET | `/skills/{skill_id}/files` | `app.skill` | `list_skill_files` | oui | `back/app/skill/router.py:572` |
| POST | `/skills/{skill_id}/release-ownership` | `app.skill` | `release_skill_ownership` | oui | `back/app/skill/router.py:95` |
| GET | `/tasks` | `app.task` | `read_tasks` | oui | `back/app/task/router.py:60` |
| POST | `/tasks` | `app.task` | `create_task` | oui | `back/app/task/router.py:185` |
| GET | `/tasks/active` | `app.task` | `read_active_tasks` | oui | `back/app/task/router.py:130` |
| POST | `/tasks/activity` | `app.task` | `read_task_activity` | oui | `back/app/task/router.py:141` |
| DELETE | `/tasks/cleanup` | `app.task` | `cleanup_tasks` | oui | `back/app/task/router.py:294` |
| GET | `/tasks/recent` | `app.task` | `read_recent_tasks` | oui | `back/app/task/router.py:80` |
| DELETE | `/tasks/{task_id}` | `app.task` | `delete_task` | oui | `back/app/task/router.py:304` |
| GET | `/tasks/{task_id}` | `app.task` | `read_task` | oui | `back/app/task/router.py:148` |
| PUT | `/tasks/{task_id}` | `app.task` | `update_task` | oui | `back/app/task/router.py:209` |
| GET | `/tasks/{task_id}/budget` | `app.task` | `read_task_budget` | oui | `back/app/task/router.py:168` |
| POST | `/tasks/{task_id}/cancel` | `app.task` | `cancel_task` | oui | `back/app/task/router.py:262` |
| GET | `/tasks/{task_id}/children` | `app.task` | `read_task_children` | oui | `back/app/task/router.py:378` |
| GET | `/tasks/{task_id}/costs` | `app.task` | `read_task_costs` | oui | `back/app/task/router.py:178` |
| POST | `/tasks/{task_id}/force-terminate` | `app.task` | `force_terminate_task` | oui | `back/app/task/router.py:277` |
| GET | `/tasks/{task_id}/full` | `app.task` | `read_task_full` | oui | `back/app/task/router.py:368` |
| POST | `/tasks/{task_id}/pause` | `app.task` | `pause_task` | oui | `back/app/task/router.py:335` |
| POST | `/tasks/{task_id}/recover-call` | `app.task` | `recover_task_call` | oui | `back/app/task/router.py:158` |
| POST | `/tasks/{task_id}/restore` | `app.task` | `restore_task` | oui | `back/app/task/router.py:321` |
| POST | `/tasks/{task_id}/resume` | `app.task` | `resume_task` | oui | `back/app/task/router.py:349` |
| POST | `/tasks/{task_id}/retry` | `app.task` | `retry_task` | oui | `back/app/task/router.py:229` |
| POST | `/tasks/{task_id}/run` | `app.task` | `run_task` | oui | `back/app/task/router.py:401` |
| GET | `/teams` | `core.team` | `list_teams` | oui | `back/core/team/router.py:14` |
| POST | `/teams` | `core.team` | `create_team` | oui | `back/core/team/router.py:33` |
| GET | `/teams/human-selection` | `core.team` | `human_selection` | oui | `back/core/team/router.py:27` |
| GET | `/teams/humans` | `core.team` | `search_humans` | oui | `back/core/team/router.py:20` |
| DELETE | `/teams/{team_id}` | `core.team` | `delete_team` | oui | `back/core/team/router.py:73` |
| PUT | `/teams/{team_id}` | `core.team` | `update_team` | oui | `back/core/team/router.py:46` |
| GET | `/teams/{team_id}/humans` | `core.team` | `team_humans` | oui | `back/core/team/router.py:94` |
| PUT | `/teams/{team_id}/humans/{user_id}` | `core.team` | `set_human_membership` | oui | `back/core/team/router.py:103` |
| PUT | `/teams/{team_id}/manager` | `core.team` | `assign_team_manager` | oui | `back/core/team/router.py:61` |
| PUT | `/teams/{team_id}/position` | `core.team` | `move_team` | oui | `back/core/team/router.py:84` |
| GET | `/topics` | `app.topic` | `read_topics` | oui | `back/app/topic/router.py:49` |
| POST | `/topics` | `app.topic` | `create_topic` | oui | `back/app/topic/router.py:106` |
| GET | `/topics/conversation` | `app.topic` | `read_conversation_topics` | oui | `back/app/topic/router.py:68` |
| GET | `/topics/document-library` | `app.topic` | `read_document_topics` | oui | `back/app/topic/router.py:113` |
| POST | `/topics/documents/classification-batch` | `app.topic` | `move_document_classifications` | oui | `back/app/topic/router.py:119` |
| PUT | `/topics/documents/{identity}/classification` | `app.topic` | `move_library_document` | oui | `back/app/topic/router.py:141` |
| GET | `/topics/keywords` | `app.topic` | `read_topic_keywords` | oui | `back/app/topic/router.py:83` |
| GET | `/topics/refs` | `app.topic` | `read_topic_refs` | oui | `back/app/topic/router.py:96` |
| PUT | `/topics/resources/{kind}/{identity}` | `app.topic` | `change_resource_topic` | oui | `back/app/topic/router.py:161` |
| DELETE | `/topics/{topic_id}` | `app.topic` | `delete_topic` | oui | `back/app/topic/router.py:274` |
| GET | `/topics/{topic_id}` | `app.topic` | `read_topic` | oui | `back/app/topic/router.py:282` |
| PUT | `/topics/{topic_id}` | `app.topic` | `update_topic` | oui | `back/app/topic/router.py:230` |
| GET | `/topics/{topic_id}/content` | `app.topic` | `read_topic_content` | oui | `back/app/topic/router.py:201` |
| GET | `/topics/{topic_id}/memories` | `app.topic` | `read_topic_memories` | oui | `back/app/topic/router.py:185` |
| POST | `/topics/{topic_id}/merge` | `app.topic` | `merge_topic` | oui | `back/app/topic/router.py:242` |
| POST | `/topics/{topic_id}/split` | `app.topic` | `split_topic` | oui | `back/app/topic/router.py:260` |
| POST | `/v1/chat/completions` | `bridge.codex` | `chat_completions` | non | `back/bridge/codex/default-agent/server.py:300` |
| GET | `/v1/galaris/capabilities` | `app.harnesses` | `capabilities` | non | `back/app/harnesses/runtime_web.py:47` |
| POST | `/v1/galaris/deep/{session}/steer` | `bridge.codex` | `steer` | non | `back/bridge/codex/default-agent/server.py:333` |
| POST | `/v1/galaris/runs` | `app.harnesses` | `start` | non | `back/app/harnesses/runtime_web.py:62` |
| GET | `/v1/galaris/runs/{identifier}` | `app.harnesses` | `status` | non | `back/app/harnesses/runtime_web.py:84` |
| POST | `/v1/galaris/runs/{identifier}/cancel` | `app.harnesses` | `cancel` | non | `back/app/harnesses/runtime_web.py:92` |
| POST | `/v1/galaris/runs/{identifier}/resume` | `app.harnesses` | `resume` | non | `back/app/harnesses/runtime_web.py:72` |
| GET | `/v1/models` | `bridge.codex` | `models` | non | `back/bridge/codex/default-agent/server.py:205` |
| GET | `/voice/conversations` | `app.voice` | `read_voice_conversations` | oui | `back/app/voice/router.py:31` |
| DELETE | `/voice/conversations/turns/{turn_id}` | `app.voice` | `delete_voice_conversation_turn` | oui | `back/app/voice/router.py:157` |
| GET | `/voice/conversations/turns/{turn_id}` | `app.voice` | `read_voice_conversation_turn` | oui | `back/app/voice/router.py:88` |
| GET | `/voice/conversations/turns/{turn_id}/dataset` | `app.voice` | `export_voice_conversation_turn` | oui | `back/app/voice/router.py:120` |
| GET | `/voice/conversations/turns/{turn_id}/deletion` | `app.voice` | `read_voice_turn_deletion` | oui | `back/app/voice/router.py:147` |
| POST | `/voice/conversations/turns/{turn_id}/force-hangup` | `app.voice` | `force_hangup_voice_conversation_turn` | oui | `back/app/voice/router.py:133` |
| PUT | `/voice/conversations/turns/{turn_id}/topic` | `app.voice` | `update_voice_conversation_turn_topic` | oui | `back/app/voice/router.py:98` |
| GET | `/voice/conversations/{conversation_id}` | `app.voice` | `read_voice_conversation` | oui | `back/app/voice/router.py:183` |
| GET | `/whatsapp/webhook` | `bridge.whatsapp` | `verify_webhook` | non | `back/bridge/whatsapp/router.py:81` |
| POST | `/whatsapp/webhook` | `bridge.whatsapp` | `receive_webhook` | non | `back/bridge/whatsapp/router.py:254` |
| GET | `/whatsapp/webhook/{service_id}` | `bridge.whatsapp` | `verify_tool_webhook` | non | `back/bridge/whatsapp/router.py:100` |
| POST | `/whatsapp/webhook/{service_id}` | `bridge.whatsapp` | `receive_tool_webhook` | non | `back/bridge/whatsapp/router.py:262` |
| POST | `/workflows/{workflow_id}/runs/{engine_run_id}/sync` | `app.process` | `sync_engine_run` | oui | `back/app/process/router.py:265` |
| WEBSOCKET | `/ws/onebot/{platform}/{user_id}` | `bridge.one_bot` | `onebot_endpoint` | non | `back/bridge/one_bot/router.py:161` |

## Modèles SQLAlchemy

| Table | Classe | Module | Historisée | Clés étrangères | Source |
|---|---|---|---:|---|---|
| `agent_groups` | `Team` | `core.team` | oui | `users.id` | `back/core/team/models.py:10` |
| `agent_harnesses` | `AgentHarness` | `app.harnesses` | non | `agents.id`, `harnesses.id` | `back/app/harnesses/models.py:69` |
| `agent_mcp_tokens` | `AgentMcpToken` | `app.mcp` | non | `agents.id` | `back/app/mcp/models.py:17` |
| `agent_skill_categories` | `AgentSkillCategory` | `app.skill` | non | `agents.id`, `skill_categories.id` | `back/app/skill/models.py:176` |
| `agent_skills` | `AgentSkill` | `app.skill` | non | `agents.id`, `skills.id` | `back/app/skill/models.py:147` |
| `agent_teams` | `AgentTeam` | `app.agent` | non | `agent_groups.id`, `agents.id` | `back/app/agent/models.py:17` |
| `agents` | `Agent` | `app.agent` | oui | `harnesses.id`, `llm_profiles.id`, `memory_items.id`, `titles.id`, `users.id` | `back/app/agent/models.py:37` |
| `assignments` | `Assignment` | `core.authorize` | oui | `roles.id`, `users.id` | `back/core/authorize/models.py:91` |
| `calendar_actions` | `CalendarAction` | `app.calendar` | oui | `calendar_events.id` | `back/app/calendar/models.py:124` |
| `calendar_event_exceptions` | `CalendarEventException` | `app.calendar` | non | `calendar_events.id` | `back/app/calendar/models.py:83` |
| `calendar_event_revisions` | `CalendarEventRevision` | `app.calendar` | non | `calendar_events.id`, `memory_items.id`, `process_definitions.id` | `back/app/calendar/models.py:182` |
| `calendar_events` | `CalendarEvent` | `app.calendar` | oui | `calendar_events.id`, `calendar_feeds.id`, `memory_items.id`, `process_definitions.id` | `back/app/calendar/models.py:50` |
| `calendar_feeds` | `CalendarFeed` | `app.calendar` | oui | `connections.id` | `back/app/calendar/models.py:12` |
| `calendar_occurrences` | `CalendarOccurrence` | `app.calendar` | non | `calendar_events.id`, `calendar_feeds.id` | `back/app/calendar/models.py:92` |
| `calendar_projection_windows` | `CalendarProjectionWindow` | `app.calendar` | non | `calendar_events.id` | `back/app/calendar/models.py:111` |
| `calendar_sync_operations` | `CalendarSyncOperation` | `app.calendar` | non | `calendar_events.id`, `calendar_feeds.id` | `back/app/calendar/models.py:141` |
| `calendar_sync_runs` | `CalendarSyncRun` | `app.calendar` | non | `calendar_feeds.id`, `calendar_sync_operations.id` | `back/app/calendar/models.py:164` |
| `calendar_triggers` | `CalendarTrigger` | `app.calendar` | non | `calendar_events.id`, `calendar_feeds.id`, `process_runs.id`, `tasks.id` | `back/app/calendar/models.py:195` |
| `chat_desktop_screen_requests` | `ChatDesktopScreenRequest` | `app.chat` | non | `chat_desktop_screen_sessions.id`, `conversation_rounds.id`, `messenger_rooms.id` | `back/app/chat/models.py:36` |
| `chat_desktop_screen_sessions` | `ChatDesktopScreenSession` | `app.chat` | non | `users.id` | `back/app/chat/models.py:25` |
| `chat_document_conversations` | `ChatDocumentConversation` | `app.chat` | non | `documents.id`, `messenger_rooms.id`, `users.id` | `back/app/chat/models.py:53` |
| `chat_draft_files` | `ChatDraftFile` | `app.chat` | non | `files.id`, `messenger_rooms.id`, `users.id` | `back/app/chat/models.py:234` |
| `chat_drafts` | `ChatDraft` | `app.chat` | non | `messenger_rooms.id`, `users.id` | `back/app/chat/models.py:219` |
| `chat_emoji_usages` | `ChatEmojiUsage` | `app.chat` | non | `users.id` | `back/app/chat/models.py:74` |
| `chat_push_deliveries` | `ChatPushDelivery` | `app.chat` | non | `chat_push_subscriptions.id`, `messenger_messages.id`, `messenger_rooms.id`, `users.id` | `back/app/chat/models.py:154` |
| `chat_push_subscriptions` | `ChatPushSubscription` | `app.chat` | non | `users.id` | `back/app/chat/models.py:111` |
| `code_conversation_links` | `CodeConversationLink` | `app.code` | non | `code_workspaces.id`, `messenger_rooms.id`, `tasks.id` | `back/app/code/models.py:44` |
| `code_display_requests` | `CodeDisplayRequest` | `app.code` | non | `code_workspaces.id`, `messenger_rooms.id`, `tasks.id` | `back/app/code/models.py:54` |
| `code_grants` | `CodeGrant` | `app.code` | non | `agents.id`, `code_workspaces.id`, `users.id` | `back/app/code/models.py:30` |
| `code_sessions` | `CodeSession` | `app.code` | non | `code_workspaces.id`, `roles.id`, `users.id` | `back/app/code/models.py:65` |
| `code_workspaces` | `CodeWorkspace` | `app.code` | non | `agents.id`, `connections.id`, `users.id` | `back/app/code/models.py:12` |
| `connection_function_state` | `ConnectionFunctionState` | `app.connection` | non | `connections.id` | `back/app/connection/models.py:55` |
| `connection_oauth` | `ConnectionOAuth` | `app.connection` | non | `connections.id` | `back/app/connection/models.py:110` |
| `connection_params` | `ConnectionParam` | `app.connection` | non | `connections.id` | `back/app/connection/models.py:36` |
| `connections` | `Connection` | `app.connection` | non | `agents.id`, `services.id` | `back/app/connection/models.py:7` |
| `contact_discovery_jobs` | `ContactDiscoveryJob` | `app.contact` | oui | `agents.id`, `memory_items.id` | `back/app/contact/models.py:15` |
| `conversation_delivery_resolutions` | `ConversationDeliveryResolution` | `app.conversation` | non | `conversation_rounds.id`, `users.id` | `back/app/conversation/models.py:93` |
| `conversation_notification_resolutions` | `ConversationNotificationResolution` | `app.conversation` | non | `conversation_process_links.id`, `conversation_task_links.id`, `users.id` | `back/app/conversation/models.py:105` |
| `conversation_process_links` | `ConversationProcessLink` | `app.conversation` | non | `conversation_rounds.id`, `messenger_messages.id`, `process_runs.id` | `back/app/conversation/models.py:391` |
| `conversation_round_attempts` | `ConversationRoundAttempt` | `app.conversation` | non | `conversation_rounds.id` | `back/app/conversation/models.py:312` |
| `conversation_round_messages` | `ConversationRoundMessage` | `app.conversation` | non | `conversation_rounds.id`, `messenger_messages.id` | `back/app/conversation/models.py:252` |
| `conversation_rounds` | `ConversationRound` | `app.conversation` | non | `conversation_rounds.id`, `memory_items.id`, `messenger_rooms.id`, `topics.id`, `users.id`, `voice_sessions.id` | `back/app/conversation/models.py:124` |
| `conversation_task_links` | `ConversationTaskLink` | `app.conversation` | non | `conversation_rounds.id`, `messenger_messages.id`, `tasks.id` | `back/app/conversation/models.py:343` |
| `dataset_aliases` | `DatasetAlias` | `app.document` | non | `documents.id` | `back/app/document/data/models.py:103` |
| `dataset_app_consents` | `DatasetAppConsent` | `app.document` | oui | `documents.id`, `users.id` | `back/app/document/data/models.py:169` |
| `dataset_appearances` | `DatasetAppearance` | `app.document` | non | `documents.id`, `users.id` | `back/app/document/data/models.py:139` |
| `dataset_attachments` | `DatasetAttachment` | `app.document` | oui | `document_attachments.id`, `documents.id`, `files.id` | `back/app/document/data/models.py:114` |
| `dataset_grants` | `DatasetGrant` | `app.document` | non | `agent_groups.id`, `agents.id`, `documents.id`, `users.id` | `back/app/document/data/models.py:89` |
| `dataset_revisions` | `LegacyDatasetRevision` | `app.document` | non | `agents.id`, `datasets.id`, `document_revisions.id`, `users.id` | `back/app/document/data/models.py:47` |
| `dataset_search_chunks` | `DatasetSearchChunk` | `app.document` | non | `dataset_search_indexes.id` | `back/app/document/data/models.py:78` |
| `dataset_search_indexes` | `DatasetSearchIndex` | `app.document` | non | `documents.id` | `back/app/document/data/models.py:60` |
| `dataset_tag_assignments` | `DatasetTagAssignment` | `app.document` | non | `dataset_tags.id`, `documents.id` | `back/app/document/data/models.py:160` |
| `dataset_tags` | `DatasetTag` | `app.document` | oui | `dataset_tags.id`, `users.id` | `back/app/document/data/models.py:150` |
| `dataset_write_budgets` | `DatasetWriteBudget` | `app.document` | non | `documents.id`, `users.id` | `back/app/document/data/models.py:128` |
| `datasets` | `LegacyDataset` | `app.document` | oui | `agents.id`, `topics.id`, `users.id` | `back/app/document/data/models.py:15` |
| `dbadmin_action_revisions` | `DbAdminActionRevision` | `core.dbadmin` | non | `dbadmin_actions.key` | `back/core/dbadmin/models.py:86` |
| `dbadmin_actions` | `DbAdminActionRecord` | `core.dbadmin` | non | — | `back/core/dbadmin/models.py:59` |
| `dbadmin_issues` | `DbAdminIssueRecord` | `core.dbadmin` | non | `dbadmin_runs.id` | `back/core/dbadmin/models.py:36` |
| `dbadmin_runs` | `DbAdminRun` | `core.dbadmin` | non | — | `back/core/dbadmin/models.py:16` |
| `deep_events` | `DeepEvent` | `app.conversation` | non | `deep_submissions.id` | `back/app/conversation/models.py:81` |
| `deep_room_modes` | `DeepRoomMode` | `app.conversation` | non | `messenger_rooms.id` | `back/app/conversation/models.py:27` |
| `deep_sessions` | `DeepSession` | `app.conversation` | non | `agents.id`, `code_workspaces.id`, `messenger_rooms.id`, `users.id` | `back/app/conversation/models.py:34` |
| `deep_submissions` | `DeepSubmission` | `app.conversation` | non | `deep_sessions.id`, `messenger_messages.id` | `back/app/conversation/models.py:58` |
| `desktop_mcp_relays` | `DesktopMcpRelay` | `app.services` | non | `services.id` | `back/app/services/desktop_relay_models.py:12` |
| `desktop_mcp_requests` | `DesktopMcpRequest` | `app.services` | non | `desktop_mcp_relays.id` | `back/app/services/desktop_relay_models.py:22` |
| `document_app_grants` | `DocumentAppGrant` | `app.document` | oui | `documents.id`, `users.id` | `back/app/document/models.py:116` |
| `document_app_write_budgets` | `DocumentAppWriteBudget` | `app.document` | non | `documents.id`, `users.id` | `back/app/document/models.py:133` |
| `document_attachments` | `DocumentAttachment` | `app.document` | non | `documents.id`, `memory_items.id` | `back/app/document/models.py:157` |
| `document_automation_jobs` | `DocumentAutomationJob` | `app.document` | non | — | `back/app/document/models.py:397` |
| `document_icons` | `DocumentIcon` | `app.document` | non | `documents.id`, `users.id` | `back/app/document/models.py:105` |
| `document_list_positions` | `DocumentListPosition` | `app.document` | non | `documents.id`, `users.id` | `back/app/document/models.py:145` |
| `document_nesting` | `DocumentNesting` | `app.document` | non | `documents.id`, `users.id` | `back/app/document/models.py:90` |
| `document_revisions` | `DocumentRevision` | `app.document` | non | `agents.id`, `document_revisions.id`, `documents.id`, `files.id`, `tasks.id`, `users.id` | `back/app/document/models.py:273` |
| `document_sharing_intents` | `DocumentSharingIntent` | `app.document` | non | `share_configs.id` | `back/app/document/models.py:35` |
| `document_sources` | `DocumentSource` | `app.document` | non | `conversation_rounds.id`, `documents.id`, `tasks.id` | `back/app/document/models.py:347` |
| `document_tag_assignments` | `DocumentTagAssignment` | `app.document` | non | `document_tags.id`, `documents.id` | `back/app/document/models.py:81` |
| `document_tag_icons` | `DocumentTagIcon` | `app.document` | oui | `users.id` | `back/app/document/models.py:71` |
| `document_tags` | `DocumentTag` | `app.document` | oui | `document_tags.id`, `memory_items.id`, `users.id` | `back/app/document/models.py:45` |
| `document_urls` | `DocumentURL` | `app.document` | non | `documents.id` | `back/app/document/models.py:262` |
| `documentation_passages` | `DocumentationPassage` | `app.documentation` | non | — | `back/app/documentation/models.py:12` |
| `documents` | `Document` | `app.document` | oui | `agents.id`, `files.id`, `topics.id`, `users.id` | `back/app/document/models.py:171` |
| `dream_receipts` | `DreamReceipt` | `app.dream` | non | — | `back/app/dream/models.py:26` |
| `failure_incident_traces` | `FailureIncidentTrace` | `app.incident` | non | `failure_incidents.id` | `back/app/incident/models.py:172` |
| `failure_incidents` | `FailureIncident` | `app.incident` | non | `agents.id`, `conversation_rounds.id`, `failure_incidents.id`, `failure_patterns.id`, `llm_calls.id`, `process_runs.id`, `task_attempts.id`, `tasks.id` | `back/app/incident/models.py:81` |
| `failure_patterns` | `FailurePattern` | `app.incident` | non | — | `back/app/incident/models.py:27` |
| `file_aliases` | `FileAlias` | `core.storage` | non | `files.id` | `back/core/storage/models.py:35` |
| `file_catalog_entries` | `FileCatalogEntry` | `app.file_share` | non | `agents.id`, `connections.id`, `memory_urls.id` | `back/app/file_share/models.py:116` |
| `file_derivatives` | `StoredFileDerivative` | `core.storage` | non | `files.id` | `back/core/storage/models.py:45` |
| `file_index_runs` | `FileIndexRun` | `app.file_share` | non | `agents.id`, `connections.id` | `back/app/file_share/models.py:162` |
| `file_observation_repairs` | `FileObservationRepair` | `app.file_share` | non | `agents.id`, `connections.id` | `back/app/file_share/models.py:189` |
| `file_operation_memos` | `FileOperationMemo` | `app.file_share` | non | `agents.id` | `back/app/file_share/models.py:104` |
| `file_owners` | `ManagedFileOwner` | `app.file_share` | non | `agents.id`, `files.id` | `back/app/file_share/models.py:94` |
| `file_stores` | `FileStore` | `core.storage` | non | — | `back/core/storage/models.py:59` |
| `files` | `StoredFile` | `core.storage` | oui | — | `back/core/storage/models.py:14` |
| `goal_calendar_plans` | `GoalCalendarPlan` | `app.goal` | non | `goals.id` | `back/app/goal/models.py:381` |
| `goal_categories` | `GoalCategory` | `app.goal` | oui | — | `back/app/goal/models.py:76` |
| `goal_cycle_triggers` | `GoalCycleTrigger` | `app.goal` | non | `goal_cycles.id`, `goals.id` | `back/app/goal/models.py:419` |
| `goal_cycles` | `GoalCycle` | `app.goal` | non | `goal_cycles.id`, `goals.id`, `llms.id`, `memory_items.id`, `tasks.id` | `back/app/goal/models.py:243` |
| `goal_occurrences` | `GoalOccurrence` | `app.goal` | non | `goal_calendar_plans.id`, `goal_cycles.id`, `goals.id` | `back/app/goal/models.py:398` |
| `goals` | `Goal` | `app.goal` | oui | `agents.id`, `connections.id`, `documents.id`, `goal_categories.id`, `goals.id`, `memory_items.id`, `process_definitions.id`, `users.id` | `back/app/goal/models.py:86` |
| `harness_execution_configurations` | `HarnessExecutionConfiguration` | `app.harnesses` | oui | — | `back/app/harnesses/models.py:18` |
| `harnesses` | `Harness` | `app.harnesses` | oui | — | `back/app/harnesses/models.py:29` |
| `hermes_agent_configs` | `HermesAgentConfig` | `bridge.hermes` | non | `agents.id` | `back/bridge/hermes/models.py:14` |
| `hermes_session_bindings` | `HermesSessionBinding` | `bridge.hermes` | non | `agents.id` | `back/bridge/hermes/models.py:72` |
| `lab_agent_reviews` | `LabAgentReview` | `app.lab` | oui | `agents.id`, `lab_evaluation_run_cases.id`, `lab_judgment_campaigns.id`, `tasks.id` | `back/app/lab/models.py:428` |
| `lab_commands` | `LabCommand` | `app.lab` | oui | `agents.id`, `tasks.id` | `back/app/lab/models.py:414` |
| `lab_evaluation_cases` | `LabEvaluationCase` | `app.lab` | oui | `lab_evaluation_cases.id`, `lab_evaluation_datasets.id` | `back/app/lab/models.py:133` |
| `lab_evaluation_datasets` | `LabEvaluationDataset` | `app.lab` | oui | — | `back/app/lab/models.py:92` |
| `lab_evaluation_run_cases` | `LabEvaluationRunCase` | `app.lab` | oui | `lab_evaluation_cases.id`, `lab_evaluation_runs.id` | `back/app/lab/models.py:292` |
| `lab_evaluation_runs` | `LabEvaluationRun` | `app.lab` | oui | `agents.id`, `lab_evaluation_datasets.id`, `llms.id`, `tasks.id` | `back/app/lab/models.py:194` |
| `lab_human_reviews` | `LabHumanReview` | `app.lab` | oui | `lab_evaluation_run_cases.id`, `lab_judgment_campaigns.id`, `users.id` | `back/app/lab/models.py:392` |
| `lab_judgment_campaigns` | `LabJudgmentCampaign` | `app.lab` | oui | `lab_evaluation_runs.id`, `llms.id` | `back/app/lab/models.py:340` |
| `lab_judgment_results` | `LabJudgmentResult` | `app.lab` | oui | `lab_evaluation_run_cases.id`, `lab_judgment_campaigns.id` | `back/app/lab/models.py:367` |
| `lab_operation_results` | `LabOperationResult` | `app.lab` | oui | `lab_operations.id` | `back/app/lab/models.py:443` |
| `lab_operations` | `LabOperation` | `app.lab` | non | `agents.id`, `tasks.id` | `back/app/lab/operation_models.py:10` |
| `lab_process_campaigns` | `LabProcessCampaign` | `app.lab` | oui | `agents.id`, `datasets.id`, `documents.id`, `users.id` | `back/app/lab/process_evaluation_models.py:24` |
| `lab_process_cases` | `LabProcessCase` | `app.lab` | oui | `lab_process_campaigns.id`, `process_runs.id` | `back/app/lab/process_evaluation_models.py:45` |
| `lab_process_tests` | `LabProcessTest` | `app.lab` | non | `documents.id`, `process_definitions.id` | `back/app/lab/process_evaluation_models.py:14` |
| `lab_task_diagnoses` | `LabTaskDiagnosis` | `app.lab` | oui | `tasks.id` | `back/app/lab/models.py:46` |
| `lab_tasks` | `LabTask` | `app.lab` | non | `tasks.id` | `back/app/lab/models.py:30` |
| `llm_call_events` | `LLMCallEvent` | `app.llm` | non | `llm_calls.id`, `llm_inferences.id` | `back/app/llm/models.py:95` |
| `llm_calls` | `LLMCall` | `app.llm` | oui | `agents.id`, `conversation_rounds.id`, `deep_sessions.id`, `deep_submissions.id`, `llm_inference_attempts.id`, `llm_profiles.id`, `llms.id`, `multimedia_generations.id`, `process_runs.id`, `task_attempts.id`, `tasks.id`, `users.id` | `back/app/llm/models.py:132` |
| `llm_credit_grants` | `InferenceCreditGrant` | `app.llm` | non | `llm_credit_requests.id`, `users.id` | `back/app/llm/budget_models.py:52` |
| `llm_credit_requests` | `InferenceCreditRequest` | `app.llm` | non | `users.id` | `back/app/llm/budget_models.py:32` |
| `llm_document_analyses` | `LLMDocumentAnalysis` | `app.llm` | non | `agents.id`, `tasks.id` | `back/app/llm/models.py:26` |
| `llm_inference_attempts` | `LLMInferenceAttempt` | `app.llm` | non | `llm_inferences.id` | `back/app/llm/models.py:66` |
| `llm_inference_commands` | `LLMInferenceCommand` | `app.llm` | non | `llm_inference_attempts.id`, `llm_inferences.id` | `back/app/llm/models.py:82` |
| `llm_inferences` | `LLMInference` | `app.llm` | non | `llm_inferences.id`, `users.id` | `back/app/llm/models.py:50` |
| `llm_profiles` | `LlmProfile` | `app.llm` | non | `llms.id` | `back/app/llm/profile_models.py:19` |
| `llm_provider_permits` | `LLMProviderPermit` | `app.llm` | non | `llm_calls.id`, `llm_providers.id` | `back/app/llm/models.py:122` |
| `llm_providers` | `LLMProvider` | `app.llm` | oui | `users.id` | `back/app/llm/provider_models.py:10` |
| `llm_user_budgets` | `InferenceBudget` | `app.llm` | non | `users.id` | `back/app/llm/budget_models.py:13` |
| `llms` | `LLM` | `app.llm` | oui | `llm_providers.id` | `back/app/llm/provider_models.py:124` |
| `mail_inbound_receipts` | `MailInboundReceipt` | `bridge.mail` | non | `agents.id`, `connections.id`, `service_action_authorizations.id` | `back/bridge/mail/models.py:138` |
| `mail_outbound_deliveries` | `MailOutboundDelivery` | `bridge.mail` | non | `agents.id`, `connections.id`, `service_action_authorizations.id`, `users.id` | `back/bridge/mail/models.py:28` |
| `memory_associations` | `MemoryAssociation` | `app.memory` | non | `memory_items.id` | `back/app/memory/models.py:980` |
| `memory_automation_jobs` | `MemoryAutomationJob` | `app.memory` | non | — | `back/app/memory/models.py:1162` |
| `memory_candidates` | `MemoryAcquisition` | `app.memory` | oui | `agents.id`, `memory_items.id`, `users.id` | `back/app/memory/models.py:892` |
| `memory_contact_identities` | `MemoryContactIdentity` | `app.memory` | non | `agents.id`, `memory_items.id`, `users.id` | `back/app/memory/models.py:698` |
| `memory_contact_items` | `MemoryContactItem` | `app.memory` | non | `agents.id`, `memory_items.id` | `back/app/memory/models.py:660` |
| `memory_context_edges` | `MemoryContextEdge` | `app.memory` | non | `memory_context_nodes.id`, `memory_items.id` | `back/app/memory/models.py:623` |
| `memory_context_nodes` | `MemoryContextNode` | `app.memory` | non | `agents.id` | `back/app/memory/models.py:568` |
| `memory_embedding_chunks` | `MemoryEmbeddingChunk` | `app.memory` | non | `memory_items.id` | `back/app/memory/models.py:1037` |
| `memory_embedding_manifests` | `MemoryEmbeddingManifest` | `app.memory` | non | `memory_items.id` | `back/app/memory/models.py:1014` |
| `memory_findings` | `MemoryFinding` | `app.memory` | non | `memory_items.id`, `users.id` | `back/app/memory/models.py:1091` |
| `memory_graph_positions` | `MemoryGraphPosition` | `app.memory` | non | `memory_graph_views.id` | `back/app/memory/models.py:57` |
| `memory_graph_views` | `MemoryGraphView` | `app.memory` | non | `agents.id`, `users.id` | `back/app/memory/models.py:43` |
| `memory_items` | `MemoryItem` | `app.memory` | oui | `agents.id`, `topics.id`, `users.id` | `back/app/memory/models.py:142` |
| `memory_links` | `MemoryLink` | `app.memory` | oui | `agents.id`, `memory_items.id` | `back/app/memory/models.py:516` |
| `memory_revisions` | `MemoryRevision` | `app.memory` | non | `agents.id`, `memory_items.id`, `tasks.id` | `back/app/memory/models.py:438` |
| `memory_sources` | `MemorySource` | `app.memory` | non | `conversation_rounds.id`, `memory_items.id`, `tasks.id` | `back/app/memory/models.py:842` |
| `memory_topic_contact_items` | `MemoryTopicContactItem` | `app.memory` | non | `memory_items.id`, `memory_topic_contact_scopes.id` | `back/app/memory/models.py:803` |
| `memory_topic_contact_scopes` | `MemoryTopicContactScope` | `app.memory` | non | `agents.id`, `memory_items.id` | `back/app/memory/models.py:762` |
| `memory_urls` | `MemoryURL` | `app.memory` | non | `memory_items.id` | `back/app/memory/models.py:498` |
| `memory_usages` | `MemoryUsage` | `app.memory` | non | `agents.id`, `memory_items.id`, `tasks.id` | `back/app/memory/models.py:945` |
| `messenger_files` | `File` | `app.messenger` | oui | `connections.id` | `back/app/messenger/models.py:448` |
| `messenger_interactions` | `Interaction` | `app.messenger` | non | `connections.id` | `back/app/messenger/models.py:194` |
| `messenger_listener_state` | `ListenerState` | `app.messenger` | non | `connections.id` | `back/app/messenger/models.py:504` |
| `messenger_message_files` | `Attachment` | `app.messenger` | non | `messenger_files.id`, `messenger_messages.id` | `back/app/messenger/models.py:485` |
| `messenger_messages` | `Message` | `app.messenger` | oui | `connections.id`, `memory_items.id`, `messenger_rooms.id`, `messenger_users.id`, `topics.id`, `users.id` | `back/app/messenger/models.py:263` |
| `messenger_room_users` | `RoomUser` | `app.messenger` | non | `messenger_messages.id`, `messenger_rooms.id`, `messenger_users.id` | `back/app/messenger/models.py:141` |
| `messenger_rooms` | `Room` | `app.messenger` | oui | `connections.id`, `topics.id` | `back/app/messenger/models.py:65` |
| `messenger_users` | `MessengerUser` | `app.messenger` | oui | `agents.id`, `services.id`, `users.id` | `back/app/messenger/models.py:98` |
| `multimedia_delivery_resolutions` | `MediaDeliveryResolution` | `app.multimedia` | non | `multimedia_output_receipts.id`, `users.id` | `back/app/multimedia/models.py:58` |
| `multimedia_generations` | `MediaGeneration` | `app.multimedia` | non | `agents.id`, `tasks.id` | `back/app/multimedia/models.py:15` |
| `multimedia_output_receipts` | `MediaOutputReceipt` | `app.multimedia` | non | `multimedia_generations.id` | `back/app/multimedia/models.py:40` |
| `params` | `Param` | `core.params` | non | — | `back/core/params/models.py:7` |
| `permission_decisions` | `PermissionDecision` | `app.messenger` | oui | `agents.id`, `messenger_interactions.id`, `users.id` | `back/app/messenger/models.py:243` |
| `plugin_development_samples` | `DevelopmentSampleState` | `app.plugin` | non | — | `back/app/plugin/models.py:48` |
| `plugin_events` | `PluginEvent` | `app.plugin` | non | `plugin_releases.id`, `users.id` | `back/app/plugin/models.py:34` |
| `plugin_releases` | `PluginRelease` | `app.plugin` | non | — | `back/app/plugin/models.py:13` |
| `privilege_list_defaults` | `PrivilegeListDefault` | `core.authorize` | non | — | `back/core/authorize/models.py:55` |
| `privilege_lists` | `PrivilegeList` | `core.authorize` | non | — | `back/core/authorize/models.py:42` |
| `privileges` | `Privilege` | `core.authorize` | non | `privilege_lists.id` | `back/core/authorize/models.py:23` |
| `process_definition_grants` | `ProcessDefinitionGrant` | `app.process` | non | `agent_groups.id`, `agents.id`, `process_definitions.id`, `users.id` | `back/app/process/models.py:76` |
| `process_definition_revisions` | `ProcessDefinitionRevision` | `app.process` | non | `agents.id`, `process_definitions.id` | `back/app/process/models.py:96` |
| `process_definitions` | `ProcessDefinition` | `app.process` | oui | `agents.id`, `documents.id`, `services.id`, `users.id` | `back/app/process/models.py:31` |
| `process_message_dispatches` | `ProcessMessageDispatch` | `app.process` | non | `process_node_runs.id`, `process_runs.id` | `back/app/process/models.py:312` |
| `process_node_attempts` | `ProcessNodeAttempt` | `app.process` | non | `process_node_runs.id`, `process_runs.id`, `tasks.id` | `back/app/process/models.py:376` |
| `process_node_runs` | `ProcessNodeRun` | `app.process` | non | `process_runs.id` | `back/app/process/models.py:276` |
| `process_parallel_start_groups` | `ProcessParallelStartGroup` | `app.process` | non | `process_definitions.id` | `back/app/process/models.py:114` |
| `process_run_events` | `ProcessRunEvent` | `app.process` | non | `process_runs.id` | `back/app/process/models.py:233` |
| `process_run_files` | `ProcessRunFile` | `app.process` | oui | `files.id`, `process_runs.id` | `back/app/process/models.py:217` |
| `process_runs` | `ProcessRun` | `app.process` | oui | `agents.id`, `process_definitions.id`, `process_node_attempts.id`, `process_runs.id`, `tasks.id`, `users.id` | `back/app/process/models.py:130` |
| `process_signal_deliveries` | `ProcessSignalDelivery` | `app.process` | non | `process_node_runs.id` | `back/app/process/models.py:335` |
| `process_signal_start_deliveries` | `ProcessSignalStartDelivery` | `app.process` | non | `process_definitions.id`, `process_node_runs.id`, `process_runs.id` | `back/app/process/models.py:356` |
| `process_start_jobs` | `ProcessStartJob` | `app.process` | non | `process_runs.id` | `back/app/process/models.py:255` |
| `process_variable_changes` | `ProcessVariableChange` | `app.process` | non | `process_node_runs.id`, `process_runs.id` | `back/app/process/models.py:297` |
| `resource_index_contents` | `ResourceIndexContent` | `app.file_share` | non | `topics.id` | `back/app/file_share/models.py:19` |
| `resource_index_links` | `ResourceIndexLink` | `app.file_share` | non | `resource_index_sources.id` | `back/app/file_share/models.py:75` |
| `resource_index_passages` | `ResourceIndexPassage` | `app.file_share` | non | `resource_index_contents.id` | `back/app/file_share/models.py:55` |
| `resource_index_sources` | `ResourceIndexSource` | `app.file_share` | non | `resource_index_contents.id`, `topics.id` | `back/app/file_share/models.py:39` |
| `role_privileges` | `RolePrivilege` | `core.authorize` | non | `privileges.id`, `roles.id` | `back/core/authorize/models.py:12` |
| `roles` | `Role` | `core.authorize` | non | — | `back/core/authorize/models.py:65` |
| `runtime_action_permissions` | `RuntimeActionPermission` | `app.services` | non | `agents.id`, `users.id` | `back/app/services/authorization_models.py:74` |
| `runtime_run_grants` | `RuntimeRunGrant` | `app.services` | non | `agent_mcp_tokens.id`, `agents.id` | `back/app/services/authorization_models.py:92` |
| `service_action_authorizations` | `ActionAuthorization` | `app.services` | non | `agents.id`, `connections.id`, `messenger_interactions.id`, `runtime_action_permissions.id`, `runtime_run_grants.id`, `services.id`, `users.id` | `back/app/services/authorization_models.py:13` |
| `service_function_state` | `ServiceFunctionState` | `app.connection` | non | `services.id` | `back/app/connection/models.py:84` |
| `service_task_mcp_receipts` | `TaskMcpReceipt` | `app.services` | non | `agents.id`, `tasks.id` | `back/app/services/models.py:28` |
| `services` | `Service` | `app.services` | non | — | `back/app/services/models.py:42` |
| `share_configs` | `ShareConfig` | `app.share` | oui | — | `back/app/share/models.py:23` |
| `share_effective_access` | `ShareEffectiveAccess` | `app.share` | non | `agents.id`, `share_configs.id`, `users.id` | `back/app/share/models.py:72` |
| `share_grants` | `ShareGrant` | `app.share` | non | `agent_groups.id`, `agents.id`, `share_configs.id`, `users.id` | `back/app/share/models.py:46` |
| `skill_categories` | `SkillCategory` | `app.skill` | oui | — | `back/app/skill/models.py:31` |
| `skill_learning_evidences` | `SkillLearningEvidence` | `app.skill` | non | `skills.id` | `back/app/skill/models.py:206` |
| `skill_ownership_releases` | `SkillOwnershipRelease` | `app.skill` | non | `agents.id`, `skills.id`, `users.id` | `back/app/skill/models.py:126` |
| `skills` | `Skill` | `app.skill` | oui | `agents.id`, `skill_categories.id` | `back/app/skill/models.py:52` |
| `task_amendments` | `TaskAmendment` | `app.task` | non | `tasks.id` | `back/app/task/models.py:262` |
| `task_attempts` | `TaskAttempt` | `app.task` | non | `tasks.id` | `back/app/task/models.py:295` |
| `task_file_link_repairs` | `TaskFileLinkRepair` | `app.task` | non | `tasks.id` | `back/app/task/models.py:249` |
| `tasks` | `Task` | `app.task` | oui | `agents.id`, `connections.id`, `goals.id`, `memory_items.id`, `messenger_messages.id`, `tasks.id`, `topics.id`, `users.id` | `back/app/task/models.py:80` |
| `team_audit` | `TeamAudit` | `core.team` | oui | — | `back/core/team/models.py:29` |
| `team_users` | `TeamUser` | `core.team` | non | `agent_groups.id`, `users.id` | `back/core/team/models.py:20` |
| `titles` | `Title` | `app.agent` | non | — | `back/app/agent/models.py:27` |
| `tool_search_documents` | `ToolSearchDocument` | `app.services` | non | — | `back/app/services/models.py:100` |
| `topics` | `Topic` | `app.topic` | oui | `memory_items.id` | `back/app/topic/models.py:15` |
| `user_help_dismissals` | `UserHelpDismissal` | `core.user` | non | `users.id` | `back/core/user/models.py:86` |
| `user_llm_preferences` | `UserLlmPreferences` | `app.llm` | non | `llm_profiles.id`, `llms.id`, `users.id` | `back/app/llm/profile_models.py:120` |
| `user_refresh_sessions` | `UserRefreshSession` | `core.user` | non | `users.id` | `back/core/user/models.py:125` |
| `user_tokens` | `UserToken` | `core.user` | non | `users.id` | `back/core/user/models.py:98` |
| `users` | `User` | `core.user` | non | — | `back/core/user/models.py:13` |
| `voice_sessions` | `VoiceConversationSession` | `app.voice` | oui | `messenger_rooms.id`, `users.id` | `back/app/voice/models.py:59` |
| `voice_turn_deletions` | `VoiceTurnDeletion` | `app.voice` | non | `agents.id`, `voice_sessions.id` | `back/app/voice/models.py:93` |

## Outils MCP natifs

| Nom | Namespace | Module | Handler | Source |
|---|---|---|---|---|
| `topic_create` | `` | `app.topic` | `mcp_topic_create` | `back/app/topic/mcp.py:127` |
| `topic_item_move` | `` | `app.topic` | `mcp_topic_item_move` | `back/app/topic/mcp.py:182` |
| `topic_items_list` | `` | `app.topic` | `mcp_topic_items_list` | `back/app/topic/mcp.py:102` |
| `topic_list` | `` | `app.topic` | `mcp_topic_list` | `back/app/topic/mcp.py:66` |
| `topic_merge` | `` | `app.topic` | `mcp_topic_merge` | `back/app/topic/mcp.py:211` |
| `topic_split` | `` | `app.topic` | `mcp_topic_split` | `back/app/topic/mcp.py:232` |
| `topic_update` | `` | `app.topic` | `mcp_topic_update` | `back/app/topic/mcp.py:152` |
| `agent_avatar_delete` | `agent` | `app.agent` | `agent_avatar_delete` | `back/app/agent/mcp.py:175` |
| `agent_avatar_generate` | `agent` | `app.agent` | `agent_avatar_generate` | `back/app/agent/mcp.py:290` |
| `agent_avatar_set` | `agent` | `app.agent` | `agent_avatar_set` | `back/app/agent/mcp.py:265` |
| `agent_connection_create` | `agent` | `app.connection` | `agent_connection_create` | `back/app/connection/agent_admin_mcp.py:53` |
| `agent_connection_delete` | `agent` | `app.connection` | `agent_connection_delete` | `back/app/connection/agent_admin_mcp.py:68` |
| `agent_connection_function_list` | `agent` | `app.connection` | `agent_connection_function_list` | `back/app/connection/agent_admin_mcp.py:92` |
| `agent_connection_function_set` | `agent` | `app.connection` | `agent_connection_function_set` | `back/app/connection/agent_admin_mcp.py:103` |
| `agent_connection_get` | `agent` | `app.connection` | `agent_connection_get` | `back/app/connection/agent_admin_mcp.py:45` |
| `agent_connection_list` | `agent` | `app.connection` | `agent_connection_list` | `back/app/connection/agent_admin_mcp.py:36` |
| `agent_connection_param_delete` | `agent` | `app.connection` | `agent_connection_param_delete` | `back/app/connection/agent_admin_mcp.py:84` |
| `agent_connection_params_set` | `agent` | `app.connection` | `agent_connection_params_set` | `back/app/connection/agent_admin_mcp.py:76` |
| `agent_connection_update` | `agent` | `app.connection` | `agent_connection_update` | `back/app/connection/agent_admin_mcp.py:60` |
| `agent_create` | `agent` | `app.agent` | `agent_create` | `back/app/agent/mcp.py:115` |
| `agent_delete` | `agent` | `app.agent` | `agent_delete` | `back/app/agent/mcp.py:158` |
| `agent_get` | `agent` | `app.agent` | `get_agent` | `back/app/agent/mcp.py:56` |
| `agent_group_create` | `agent` | `app.agent` | `agent_group_create` | `back/app/agent/mcp.py:237` |
| `agent_group_delete` | `agent` | `app.agent` | `agent_group_delete` | `back/app/agent/mcp.py:255` |
| `agent_group_list` | `agent` | `app.agent` | `agent_group_list` | `back/app/agent/mcp.py:231` |
| `agent_group_update` | `agent` | `app.agent` | `agent_group_update` | `back/app/agent/mcp.py:243` |
| `agent_harness_action` | `agent` | `app.harnesses` | `agent_harness_action` | `back/app/harnesses/mcp.py:62` |
| `agent_harness_blockers` | `agent` | `app.harnesses` | `agent_harness_blockers` | `back/app/harnesses/mcp.py:81` |
| `agent_harness_get` | `agent` | `app.harnesses` | `agent_harness_get` | `back/app/harnesses/mcp.py:17` |
| `agent_harness_logs` | `agent` | `app.harnesses` | `agent_harness_logs` | `back/app/harnesses/mcp.py:72` |
| `agent_harness_reset` | `agent` | `app.harnesses` | `agent_harness_reset` | `back/app/harnesses/mcp.py:38` |
| `agent_harness_set` | `agent` | `app.harnesses` | `agent_harness_set` | `back/app/harnesses/mcp.py:24` |
| `agent_harness_status` | `agent` | `app.harnesses` | `agent_harness_status` | `back/app/harnesses/mcp.py:51` |
| `agent_list` | `agent` | `app.agent` | `list_agents` | `back/app/agent/mcp.py:29` |
| `agent_options` | `agent` | `app.agent` | `agent_options` | `back/app/agent/mcp.py:169` |
| `agent_service_list` | `agent` | `app.connection` | `agent_service_list` | `back/app/connection/agent_admin_mcp.py:25` |
| `agent_team_list` | `agent` | `app.agent` | `agent_team_list` | `back/app/agent/mcp.py:183` |
| `agent_team_set` | `agent` | `app.agent` | `agent_team_set` | `back/app/agent/mcp.py:190` |
| `agent_title_create` | `agent` | `app.agent` | `agent_title_create` | `back/app/agent/mcp.py:204` |
| `agent_title_delete` | `agent` | `app.agent` | `agent_title_delete` | `back/app/agent/mcp.py:222` |
| `agent_title_list` | `agent` | `app.agent` | `agent_title_list` | `back/app/agent/mcp.py:198` |
| `agent_title_update` | `agent` | `app.agent` | `agent_title_update` | `back/app/agent/mcp.py:210` |
| `agent_update` | `agent` | `app.agent` | `agent_update` | `back/app/agent/mcp.py:137` |
| `team_list` | `agent` | `app.agent` | `team_list` | `back/app/agent/mcp.py:72` |
| `team_members` | `agent` | `app.agent` | `team_members` | `back/app/agent/mcp.py:90` |
| `browser_back` | `browser` | `app.browser` | `browser_back` | `back/app/browser/mcp.py:489` |
| `browser_click` | `browser` | `app.browser` | `browser_click` | `back/app/browser/mcp.py:419` |
| `browser_close` | `browser` | `app.browser` | `browser_close` | `back/app/browser/mcp.py:502` |
| `browser_content` | `browser` | `app.browser` | `browser_content` | `back/app/browser/mcp.py:339` |
| `browser_navigate` | `browser` | `app.browser` | `browser_navigate` | `back/app/browser/mcp.py:323` |
| `browser_open` | `browser` | `app.browser` | `browser_open` | `back/app/browser/mcp.py:289` |
| `browser_press` | `browser` | `app.browser` | `browser_press` | `back/app/browser/mcp.py:459` |
| `browser_screenshot` | `browser` | `app.browser` | `browser_screenshot` | `back/app/browser/mcp.py:384` |
| `browser_scroll` | `browser` | `app.browser` | `browser_scroll` | `back/app/browser/mcp.py:474` |
| `browser_type` | `browser` | `app.browser` | `browser_type` | `back/app/browser/mcp.py:434` |
| `search_web` | `browser` | `app.services` | `search_web` | `back/app/services/mcp.py:82` |
| `calendar_action_set` | `calendar` | `app.calendar` | `calendar_action_set` | `back/app/calendar/mcp.py:329` |
| `calendar_actions` | `calendar` | `app.calendar` | `calendar_actions` | `back/app/calendar/mcp.py:321` |
| `calendar_create_event` | `calendar` | `app.calendar` | `calendar_create_event` | `back/app/calendar/mcp.py:180` |
| `calendar_delete_event` | `calendar` | `app.calendar` | `calendar_delete_event` | `back/app/calendar/mcp.py:288` |
| `calendar_event_get` | `calendar` | `app.calendar` | `calendar_event_get` | `back/app/calendar/mcp.py:312` |
| `calendar_events` | `calendar` | `app.calendar` | `calendar_events` | `back/app/calendar/mcp.py:77` |
| `calendar_find_free_slots` | `calendar` | `app.calendar` | `calendar_find_free_slots` | `back/app/calendar/mcp.py:138` |
| `calendar_is_available` | `calendar` | `app.calendar` | `calendar_is_available` | `back/app/calendar/mcp.py:112` |
| `calendar_list` | `calendar` | `app.calendar` | `calendar_list` | `back/app/calendar/mcp.py:53` |
| `calendar_update_event` | `calendar` | `app.calendar` | `calendar_update_event` | `back/app/calendar/mcp.py:230` |
| `chat_choice_resolve` | `chat` | `app.conversation` | `chat_choice_resolve` | `back/app/conversation/mcp.py:966` |
| `chat_repository_show` | `chat` | `app.conversation` | `chat_repository_show` | `back/app/conversation/mcp.py:130` |
| `chat_round_get` | `chat` | `app.conversation` | `chat_round_get` | `back/app/conversation/mcp.py:255` |
| `chat_screenshot` | `chat` | `app.chat` | `chat_screenshot` | `back/app/chat/mcp.py:40` |
| `voice_call_list` | `chat` | `app.voice` | `mcp_list_voice_calls` | `back/app/voice/mcp.py:373` |
| `voice_call_start` | `chat` | `app.voice` | `mcp_start_voice_call` | `back/app/voice/mcp.py:315` |
| `voice_call_stop` | `chat` | `app.voice` | `mcp_stop_voice_call` | `back/app/voice/mcp.py:341` |
| `voice_turn_get` | `chat` | `app.voice` | `voice_turn_get` | `back/app/voice/mcp.py:52` |
| `console_exec` | `console` | `app.console` | `console_exec` | `back/app/console/mcp.py:56` |
| `console_poll` | `console` | `app.console` | `console_poll` | `back/app/console/mcp.py:104` |
| `console_start` | `console` | `app.console` | `console_start` | `back/app/console/mcp.py:83` |
| `console_status` | `console` | `app.console` | `console_status` | `back/app/console/mcp.py:41` |
| `console_stop` | `console` | `app.console` | `console_stop` | `back/app/console/mcp.py:133` |
| `console_write` | `console` | `app.console` | `console_write` | `back/app/console/mcp.py:118` |
| `contact_create` | `contact` | `app.contact` | `mcp_contact_create` | `back/app/contact/mcp.py:68` |
| `contact_get` | `contact` | `app.contact` | `mcp_contact_get` | `back/app/contact/mcp.py:54` |
| `contact_list` | `contact` | `app.contact` | `mcp_contact_list` | `back/app/contact/mcp.py:32` |
| `contact_update` | `contact` | `app.contact` | `mcp_contact_update` | `back/app/contact/mcp.py:92` |
| `document_analysis_cancel` | `document` | `app.llm` | `document_analysis_cancel` | `back/app/llm/mcp.py:56` |
| `document_analysis_get` | `document` | `app.llm` | `document_analysis_get` | `back/app/llm/mcp.py:47` |
| `document_analyze` | `document` | `app.llm` | `document_analyze` | `back/app/llm/mcp.py:31` |
| `document_chart` | `document` | `app.document` | `document_chart` | `back/app/document/mcp.py:35` |
| `document_revision_compare` | `document` | `app.document` | `document_revision_compare` | `back/app/document/mcp.py:79` |
| `document_revision_list` | `document` | `app.document` | `document_revision_list` | `back/app/document/mcp.py:62` |
| `document_share` | `document` | `app.document` | `document_share` | `back/app/document/mcp.py:159` |
| `document_sharing` | `document` | `app.document` | `document_sharing` | `back/app/document/mcp.py:92` |
| `document_show` | `document` | `app.conversation` | `document_show` | `back/app/conversation/mcp.py:115` |
| `dataset_query` | `file_sharing` | `app.document` | `dataset_query` | `back/app/document/data/mcp.py:49` |
| `file_append` | `file_sharing` | `app.file_share` | `append_file` | `back/app/file_share/mcp.py:549` |
| `file_copy` | `file_sharing` | `app.file_share` | `copy_file` | `back/app/file_share/mcp.py:660` |
| `file_create` | `file_sharing` | `app.file_share` | `create_file` | `back/app/file_share/mcp.py:459` |
| `file_delete` | `file_sharing` | `app.file_share` | `delete_file` | `back/app/file_share/mcp.py:742` |
| `file_edit` | `file_sharing` | `app.file_share` | `edit_file` | `back/app/file_share/mcp.py:592` |
| `file_info` | `file_sharing` | `app.file_share` | `file_info` | `back/app/file_share/mcp.py:195` |
| `file_list` | `file_sharing` | `app.file_share` | `list_files` | `back/app/file_share/mcp.py:167` |
| `file_move` | `file_sharing` | `app.file_share` | `move_file` | `back/app/file_share/mcp.py:712` |
| `file_read` | `file_sharing` | `app.file_share` | `read_file` | `back/app/file_share/mcp.py:314` |
| `file_rename` | `file_sharing` | `app.file_share` | `rename_file` | `back/app/file_share/mcp.py:691` |
| `file_schemes` | `file_sharing` | `app.file_share` | `file_schemes` | `back/app/file_share/mcp.py:142` |
| `file_search` | `file_sharing` | `app.file_share` | `search_files` | `back/app/file_share/mcp.py:243` |
| `file_to_pdf` | `file_sharing` | `app.file_share` | `file_to_pdf` | `back/app/file_share/mcp.py:348` |
| `file_write` | `file_sharing` | `app.file_share` | `write_file` | `back/app/file_share/mcp.py:512` |
| `documentation_catalog` | `galaris` | `app.services` | `documentation_catalog` | `back/app/services/mcp.py:49` |
| `documentation_search` | `galaris` | `app.services` | `documentation_search` | `back/app/services/mcp.py:62` |
| `incident_get` | `galaris` | `app.incident` | `incident_get` | `back/app/incident/mcp.py:76` |
| `incidents_list` | `galaris` | `app.incident` | `incidents_list` | `back/app/incident/mcp.py:31` |
| `llm_call` | `galaris` | `app.llm` | `mcp_llm_call` | `back/app/llm/mcp.py:72` |
| `llm_calls` | `galaris` | `app.llm` | `mcp_llm_calls` | `back/app/llm/mcp.py:90` |
| `goal_ask_referrer` | `goal` | `app.goal` | `mcp_goal_ask_referrer` | `back/app/goal/mcp.py:184` |
| `goal_complete` | `goal` | `app.goal` | `mcp_goal_complete` | `back/app/goal/mcp.py:526` |
| `goal_create` | `goal` | `app.goal` | `mcp_goal_create` | `back/app/goal/mcp.py:237` |
| `goal_delete` | `goal` | `app.goal` | `mcp_goal_delete` | `back/app/goal/mcp.py:580` |
| `goal_pause` | `goal` | `app.goal` | `mcp_goal_pause` | `back/app/goal/mcp.py:478` |
| `goal_resume` | `goal` | `app.goal` | `mcp_goal_resume` | `back/app/goal/mcp.py:502` |
| `goal_retrospective_evidence` | `goal` | `app.goal` | `goal_retrospective_evidence` | `back/app/goal/mcp.py:47` |
| `goal_retrospective_learn` | `goal` | `app.goal` | `goal_retrospective_learn` | `back/app/goal/mcp.py:68` |
| `goal_retrospective_record` | `goal` | `app.goal` | `goal_retrospective_record` | `back/app/goal/mcp.py:84` |
| `goal_run_now` | `goal` | `app.goal` | `mcp_goal_run_now` | `back/app/goal/mcp.py:552` |
| `goal_update` | `goal` | `app.goal` | `mcp_goal_update` | `back/app/goal/mcp.py:399` |
| `goal_update_suivi` | `goal` | `app.goal` | `mcp_goal_update_suivi` | `back/app/goal/mcp.py:356` |
| `lab_campaign_get` | `lab` | `app.lab` | `lab_campaign_get` | `back/app/lab/mcp.py:611` |
| `lab_campaign_list` | `lab` | `app.lab` | `lab_campaign_list` | `back/app/lab/mcp.py:598` |
| `lab_case_create` | `lab` | `app.lab` | `lab_case_create` | `back/app/lab/mcp.py:290` |
| `lab_case_delete` | `lab` | `app.lab` | `lab_case_delete` | `back/app/lab/mcp.py:342` |
| `lab_case_duplicate` | `lab` | `app.lab` | `lab_case_duplicate` | `back/app/lab/mcp.py:324` |
| `lab_case_get` | `lab` | `app.lab` | `lab_case_get` | `back/app/lab/mcp.py:277` |
| `lab_case_import` | `lab` | `app.lab` | `lab_case_import` | `back/app/lab/mcp.py:408` |
| `lab_case_list` | `lab` | `app.lab` | `lab_case_list` | `back/app/lab/mcp.py:264` |
| `lab_case_restore_source` | `lab` | `app.lab` | `lab_case_restore_source` | `back/app/lab/mcp.py:361` |
| `lab_case_update` | `lab` | `app.lab` | `lab_case_update` | `back/app/lab/mcp.py:307` |
| `lab_content_read` | `lab` | `app.lab` | `lab_content_read` | `back/app/lab/mcp.py:859` |
| `lab_dataset_clone` | `lab` | `app.lab` | `lab_dataset_clone` | `back/app/lab/mcp.py:229` |
| `lab_dataset_create` | `lab` | `app.lab` | `lab_dataset_create` | `back/app/lab/mcp.py:196` |
| `lab_dataset_delete` | `lab` | `app.lab` | `lab_dataset_delete` | `back/app/lab/mcp.py:247` |
| `lab_dataset_generate` | `lab` | `app.lab` | `lab_dataset_generate` | `back/app/lab/mcp.py:644` |
| `lab_dataset_get` | `lab` | `app.lab` | `lab_dataset_get` | `back/app/lab/mcp.py:181` |
| `lab_dataset_list` | `lab` | `app.lab` | `lab_dataset_list` | `back/app/lab/mcp.py:168` |
| `lab_dataset_update` | `lab` | `app.lab` | `lab_dataset_update` | `back/app/lab/mcp.py:212` |
| `lab_expected_generate` | `lab` | `app.lab` | `lab_expected_generate` | `back/app/lab/mcp.py:662` |
| `lab_get` | `lab` | `app.lab` | `lab_get` | `back/app/lab/mcp.py:105` |
| `lab_input_preview` | `lab` | `app.lab` | `lab_input_preview` | `back/app/lab/mcp.py:382` |
| `lab_list` | `lab` | `app.lab` | `lab_list` | `back/app/lab/mcp.py:88` |
| `lab_models` | `lab` | `app.lab` | `lab_models` | `back/app/lab/mcp.py:123` |
| `lab_operation_cancel` | `lab` | `app.lab` | `lab_operation_cancel` | `back/app/lab/mcp.py:741` |
| `lab_operation_get` | `lab` | `app.lab` | `lab_operation_get` | `back/app/lab/mcp.py:728` |
| `lab_process_campaign_cancel` | `lab` | `app.lab` | `lab_process_campaign_cancel` | `back/app/lab/mcp.py:76` |
| `lab_process_campaign_get` | `lab` | `app.lab` | `lab_process_campaign_get` | `back/app/lab/mcp.py:68` |
| `lab_process_campaign_start` | `lab` | `app.lab` | `lab_process_campaign_start` | `back/app/lab/mcp.py:53` |
| `lab_process_dataset_create` | `lab` | `app.lab` | `lab_process_dataset_create` | `back/app/lab/mcp.py:36` |
| `lab_process_dataset_generate` | `lab` | `app.lab` | `lab_process_dataset_generate` | `back/app/lab/mcp.py:43` |
| `lab_prompt_defaults` | `lab` | `app.lab` | `lab_prompt_defaults` | `back/app/lab/mcp.py:148` |
| `lab_review_get` | `lab` | `app.lab` | `lab_review_get` | `back/app/lab/mcp.py:830` |
| `lab_review_list` | `lab` | `app.lab` | `lab_review_list` | `back/app/lab/mcp.py:817` |
| `lab_review_submit` | `lab` | `app.lab` | `lab_review_submit` | `back/app/lab/mcp.py:843` |
| `lab_run_analyze` | `lab` | `app.lab` | `lab_run_analyze` | `back/app/lab/mcp.py:686` |
| `lab_run_cancel` | `lab` | `app.lab` | `lab_run_cancel` | `back/app/lab/mcp.py:530` |
| `lab_run_compare` | `lab` | `app.lab` | `lab_run_compare` | `back/app/lab/mcp.py:624` |
| `lab_run_delete` | `lab` | `app.lab` | `lab_run_delete` | `back/app/lab/mcp.py:577` |
| `lab_run_get` | `lab` | `app.lab` | `lab_run_get` | `back/app/lab/mcp.py:504` |
| `lab_run_list` | `lab` | `app.lab` | `lab_run_list` | `back/app/lab/mcp.py:491` |
| `lab_run_rejudge` | `lab` | `app.lab` | `lab_run_rejudge` | `back/app/lab/mcp.py:558` |
| `lab_run_results` | `lab` | `app.lab` | `lab_run_results` | `back/app/lab/mcp.py:517` |
| `lab_run_resume` | `lab` | `app.lab` | `lab_run_resume` | `back/app/lab/mcp.py:543` |
| `lab_run_start` | `lab` | `app.lab` | `lab_run_start` | `back/app/lab/mcp.py:475` |
| `lab_source_list` | `lab` | `app.lab` | `lab_source_list` | `back/app/lab/mcp.py:395` |
| `lab_task_add` | `lab` | `app.lab` | `lab_task_add` | `back/app/lab/mcp.py:778` |
| `lab_task_analyze` | `lab` | `app.lab` | `lab_task_analyze` | `back/app/lab/mcp.py:709` |
| `lab_task_candidates` | `lab` | `app.lab` | `lab_task_candidates` | `back/app/lab/mcp.py:752` |
| `lab_task_diagnoses` | `lab` | `app.lab` | `lab_task_diagnoses` | `back/app/lab/mcp.py:804` |
| `lab_task_list` | `lab` | `app.lab` | `lab_task_list` | `back/app/lab/mcp.py:765` |
| `lab_task_remove` | `lab` | `app.lab` | `lab_task_remove` | `back/app/lab/mcp.py:790` |
| `lab_topic_agent_list` | `lab` | `app.lab` | `lab_topic_agent_list` | `back/app/lab/mcp.py:425` |
| `lab_topic_messages_import` | `lab` | `app.lab` | `lab_topic_messages_import` | `back/app/lab/mcp.py:462` |
| `lab_topic_messages_preview` | `lab` | `app.lab` | `lab_topic_messages_preview` | `back/app/lab/mcp.py:449` |
| `lab_topic_person_list` | `lab` | `app.lab` | `lab_topic_person_list` | `back/app/lab/mcp.py:436` |
| `mail_connection_status` | `mail` | `bridge.mail` | `mail_connection_status` | `back/bridge/mail/mcp.py:44` |
| `mail_forward` | `mail` | `bridge.mail` | `mail_forward` | `back/bridge/mail/mcp.py:216` |
| `mail_get` | `mail` | `bridge.mail` | `mail_get` | `back/bridge/mail/mcp.py:116` |
| `mail_list_mailboxes` | `mail` | `bridge.mail` | `mail_list_mailboxes` | `back/bridge/mail/mcp.py:55` |
| `mail_move` | `mail` | `bridge.mail` | `mail_move` | `back/bridge/mail/mcp.py:285` |
| `mail_process` | `mail` | `bridge.mail` | `mail_process` | `back/bridge/mail/mcp.py:33` |
| `mail_reply` | `mail` | `bridge.mail` | `mail_reply` | `back/bridge/mail/mcp.py:181` |
| `mail_search` | `mail` | `bridge.mail` | `mail_search` | `back/bridge/mail/mcp.py:69` |
| `mail_send` | `mail` | `bridge.mail` | `mail_send` | `back/bridge/mail/mcp.py:142` |
| `mail_set_flags` | `mail` | `bridge.mail` | `mail_set_flags` | `back/bridge/mail/mcp.py:261` |
| `mail_trash` | `mail` | `bridge.mail` | `mail_trash` | `back/bridge/mail/mcp.py:294` |
| `memory_forget` | `memory` | `app.memory` | `memory_forget` | `back/app/memory/mcp.py:324` |
| `memory_remember` | `memory` | `app.memory` | `memory_remember` | `back/app/memory/mcp.py:208` |
| `memory_summarize` | `memory` | `app.memory` | `memory_summarize` | `back/app/memory/mcp.py:345` |
| `memory_upcoming` | `memory` | `app.memory` | `memory_upcoming` | `back/app/memory/mcp.py:301` |
| `messenger_list_rooms` | `messenger` | `app.messenger` | `mcp_list_rooms` | `back/app/messenger/mcp.py:780` |
| `messenger_room_history` | `messenger` | `app.messenger` | `mcp_room_history` | `back/app/messenger/mcp.py:818` |
| `messenger_room_send_file` | `messenger` | `app.messenger` | `mcp_room_send_file` | `back/app/messenger/mcp.py:1041` |
| `messenger_room_send_message` | `messenger` | `app.messenger` | `mcp_room_send_message` | `back/app/messenger/mcp.py:335` |
| `messenger_search_users` | `messenger` | `app.messenger` | `mcp_search_users` | `back/app/messenger/mcp.py:893` |
| `messenger_send_audio_message` | `messenger` | `app.messenger` | `mcp_send_audio_message` | `back/app/messenger/mcp.py:667` |
| `messenger_send_file_to_user` | `messenger` | `app.messenger` | `mcp_send_file_to_user` | `back/app/messenger/mcp.py:985` |
| `messenger_send_message_to_user` | `messenger` | `app.messenger` | `mcp_send_message_to_user` | `back/app/messenger/mcp.py:391` |
| `audio_read` | `multimedia` | `app.multimedia` | `audio_read` | `back/app/multimedia/mcp.py:14` |
| `audio_transcribe` | `multimedia` | `app.audio` | `transcribe_audio_file` | `back/app/audio/mcp.py:344` |
| `image_from_pdf` | `multimedia` | `app.image` | `image_from_pdf` | `back/app/image/mcp.py:146` |
| `image_generate` | `multimedia` | `app.image` | `generate_image` | `back/app/image/mcp.py:200` |
| `image_read` | `multimedia` | `app.image` | `describe_image` | `back/app/image/mcp.py:284` |
| `multimedia_get_run` | `multimedia` | `app.multimedia` | `multimedia_get_run` | `back/app/multimedia/mcp.py:67` |
| `music_generate` | `multimedia` | `app.multimedia` | `music_generate` | `back/app/multimedia/mcp.py:43` |
| `sound_generate` | `multimedia` | `app.multimedia` | `sound_generate` | `back/app/multimedia/mcp.py:36` |
| `video_generate` | `multimedia` | `app.multimedia` | `video_generate` | `back/app/multimedia/mcp.py:52` |
| `video_read` | `multimedia` | `app.multimedia` | `video_read` | `back/app/multimedia/mcp.py:19` |
| `process_activity_complete` | `process` | `app.process` | `process_activity_complete` | `back/app/process/mcp.py:93` |
| `process_activity_question` | `process` | `app.process` | `process_activity_question` | `back/app/process/mcp.py:108` |
| `process_admin_analyze_run` | `process` | `app.process` | `process_admin_analyze_run` | `back/app/process/mcp.py:632` |
| `process_admin_cancel_run` | `process` | `app.process` | `process_admin_cancel_run` | `back/app/process/mcp.py:604` |
| `process_admin_create` | `process` | `app.process` | `process_admin_create` | `back/app/process/mcp.py:391` |
| `process_admin_delete` | `process` | `app.process` | `process_admin_delete` | `back/app/process/mcp.py:474` |
| `process_admin_delete_run` | `process` | `app.process` | `process_admin_delete_run` | `back/app/process/mcp.py:646` |
| `process_admin_engines` | `process` | `app.process` | `process_admin_engines` | `back/app/process/mcp.py:303` |
| `process_admin_get` | `process` | `app.process` | `process_admin_get` | `back/app/process/mcp.py:371` |
| `process_admin_get_run` | `process` | `app.process` | `process_admin_get_run` | `back/app/process/mcp.py:570` |
| `process_admin_list` | `process` | `app.process` | `process_admin_list` | `back/app/process/mcp.py:340` |
| `process_admin_list_runs` | `process` | `app.process` | `process_admin_list_runs` | `back/app/process/mcp.py:539` |
| `process_admin_refresh_run` | `process` | `app.process` | `process_admin_refresh_run` | `back/app/process/mcp.py:590` |
| `process_admin_retry_run` | `process` | `app.process` | `process_admin_retry_run` | `back/app/process/mcp.py:618` |
| `process_admin_start` | `process` | `app.process` | `process_admin_start` | `back/app/process/mcp.py:496` |
| `process_admin_sync` | `process` | `app.process` | `process_admin_sync` | `back/app/process/mcp.py:323` |
| `process_admin_update` | `process` | `app.process` | `process_admin_update` | `back/app/process/mcp.py:422` |
| `process_analyze_run` | `process` | `app.process` | `process_analyze_run` | `back/app/process/mcp.py:289` |
| `process_archive` | `process` | `app.process` | `process_archive` | `back/app/process/mcp.py:158` |
| `process_create` | `process` | `app.process` | `process_create` | `back/app/process/mcp.py:116` |
| `process_history` | `process` | `app.process` | `process_history` | `back/app/process/mcp.py:144` |
| `process_pending` | `process` | `app.conversation` | `process_pending` | `back/app/conversation/mcp.py:1025` |
| `process_prepare` | `process` | `app.conversation` | `process_prepare` | `back/app/conversation/mcp.py:1127` |
| `process_respond` | `process` | `app.conversation` | `process_respond` | `back/app/conversation/mcp.py:1016` |
| `process_restore` | `process` | `app.process` | `process_restore` | `back/app/process/mcp.py:152` |
| `process_run_cancel` | `process` | `app.process` | `process_run_cancel` | `back/app/process/mcp.py:202` |
| `process_run_children` | `process` | `app.process` | `process_run_children` | `back/app/process/mcp.py:173` |
| `process_run_control` | `process` | `app.process` | `process_run_control` | `back/app/process/mcp.py:193` |
| `process_run_metrics` | `process` | `app.process` | `process_run_metrics` | `back/app/process/mcp.py:187` |
| `process_run_occurrence` | `process` | `app.process` | `process_run_occurrence` | `back/app/process/mcp.py:181` |
| `process_run_retry` | `process` | `app.process` | `process_run_retry` | `back/app/process/mcp.py:219` |
| `process_run_signal` | `process` | `app.process` | `process_run_signal` | `back/app/process/mcp.py:210` |
| `process_share` | `process` | `app.process` | `process_share` | `back/app/process/mcp.py:164` |
| `process_start` | `process` | `app.process` | `process_start` | `back/app/process/mcp.py:243` |
| `process_start_conversation` | `process` | `app.conversation` | `process_start_conversation` | `back/app/conversation/mcp.py:1160` |
| `process_update` | `process` | `app.process` | `process_update` | `back/app/process/mcp.py:125` |
| `process_validate` | `process` | `app.process` | `process_validate` | `back/app/process/mcp.py:135` |
| `rest_request` | `rest` | `app.services` | `rest_request` | `back/app/services/mcp.py:29` |
| `service_catalog_refresh` | `service` | `app.services` | `service_catalog_refresh` | `back/app/services/mcp.py:215` |
| `service_connection_create` | `service` | `app.connection` | `service_connection_create` | `back/app/connection/mcp.py:20` |
| `service_connection_delete` | `service` | `app.connection` | `service_connection_delete` | `back/app/connection/mcp.py:30` |
| `service_connection_function_list` | `service` | `app.connection` | `service_connection_function_list` | `back/app/connection/mcp.py:50` |
| `service_connection_function_set` | `service` | `app.connection` | `service_connection_function_set` | `back/app/connection/mcp.py:55` |
| `service_connection_get` | `service` | `app.connection` | `service_connection_get` | `back/app/connection/mcp.py:15` |
| `service_connection_list` | `service` | `app.connection` | `service_connection_list` | `back/app/connection/mcp.py:10` |
| `service_connection_param_delete` | `service` | `app.connection` | `service_connection_param_delete` | `back/app/connection/mcp.py:40` |
| `service_connection_params_set` | `service` | `app.connection` | `service_connection_params_set` | `back/app/connection/mcp.py:35` |
| `service_connection_test` | `service` | `app.connection` | `service_connection_test` | `back/app/connection/mcp.py:45` |
| `service_connection_update` | `service` | `app.connection` | `service_connection_update` | `back/app/connection/mcp.py:25` |
| `service_create` | `service` | `app.services` | `service_create` | `back/app/services/mcp.py:161` |
| `service_delete` | `service` | `app.services` | `service_delete` | `back/app/services/mcp.py:179` |
| `service_function_get` | `service` | `app.services` | `service_function_get` | `back/app/services/mcp.py:203` |
| `service_function_list` | `service` | `app.services` | `service_function_list` | `back/app/services/mcp.py:197` |
| `service_function_set` | `service` | `app.services` | `service_function_set` | `back/app/services/mcp.py:209` |
| `service_get` | `service` | `app.services` | `service_get` | `back/app/services/mcp.py:155` |
| `service_global_params_set` | `service` | `app.services` | `service_global_params_set` | `back/app/services/mcp.py:185` |
| `service_impact` | `service` | `app.services` | `service_impact` | `back/app/services/mcp.py:173` |
| `service_list` | `service` | `app.services` | `service_list` | `back/app/services/mcp.py:149` |
| `service_mcp_test` | `service` | `app.services` | `service_mcp_test` | `back/app/services/mcp.py:191` |
| `service_update` | `service` | `app.services` | `service_update` | `back/app/services/mcp.py:167` |
| `services_list` | `service` | `app.services` | `list_mcp_tools` | `back/app/services/mcp.py:100` |
| `skill_delete` | `skills` | `app.skill` | `mcp_skill_delete` | `back/app/skill/mcp.py:64` |
| `skill_read` | `skills` | `app.skill` | `mcp_skill_read` | `back/app/skill/mcp.py:31` |
| `skill_release_ownership` | `skills` | `app.skill` | `mcp_skill_release_ownership` | `back/app/skill/mcp.py:90` |
| `skill_set_authorization` | `skills` | `app.skill` | `mcp_skill_set_authorization` | `back/app/skill/mcp.py:72` |
| `skill_set_category_authorization` | `skills` | `app.skill` | `mcp_skill_set_category_authorization` | `back/app/skill/mcp.py:81` |
| `skill_set_enabled` | `skills` | `app.skill` | `mcp_skill_set_enabled` | `back/app/skill/mcp.py:56` |
| `skill_update` | `skills` | `app.skill` | `mcp_skill_update` | `back/app/skill/mcp.py:48` |
| `skills_list` | `skills` | `app.skill` | `mcp_skills_list` | `back/app/skill/mcp.py:14` |
| `task_cancel` | `task` | `app.conversation` | `task_cancel` | `back/app/conversation/mcp.py:1110` |
| `task_get` | `task` | `app.conversation` | `task_get` | `back/app/conversation/mcp.py:944` |
| `task_list` | `task` | `app.conversation` | `task_list` | `back/app/conversation/mcp.py:899` |
| `task_pause` | `task` | `app.conversation` | `task_pause` | `back/app/conversation/mcp.py:1055` |
| `task_resume` | `task` | `app.conversation` | `task_resume` | `back/app/conversation/mcp.py:1073` |
| `task_run` | `task` | `app.conversation` | `task_run` | `back/app/conversation/mcp.py:620` |
| `task_update` | `task` | `app.task` | `mcp_work_update` | `back/app/task/mcp.py:111` |

## Privilèges déclarés

| Constante | Module | Libellé | Source |
|---|---|---|---|
| `AGENT_ACCESS` | `app.agent` | privilege.AGENT_ACCESS | `back/core/authorize/privileges.catalog:3` |
| `AGENT_API_ACCESS` | `app.agent` | privilege.AGENT_API_ACCESS | `back/core/authorize/privileges.catalog:4` |
| `AGENT_EDIT` | `app.agent` | privilege.AGENT_EDIT | `back/core/authorize/privileges.catalog:5` |
| `AGENT_MANAGE_ALL` | `app.agent` | privilege.AGENT_MANAGE_ALL | `back/core/authorize/privileges.catalog:6` |
| `JANUS_CONFIG_ACCESS` | `app.agent` | privilege.JANUS_CONFIG_ACCESS | `back/core/authorize/privileges.catalog:7` |
| `JANUS_CONFIG_EDIT` | `app.agent` | privilege.JANUS_CONFIG_EDIT | `back/core/authorize/privileges.catalog:8` |
| `AUDIO_CONFIG_ACCESS` | `app.audio` | privilege.AUDIO_CONFIG_ACCESS | `back/core/authorize/privileges.catalog:9` |
| `AUDIO_CONFIG_EDIT` | `app.audio` | privilege.AUDIO_CONFIG_EDIT | `back/core/authorize/privileges.catalog:10` |
| `BROWSER_CONFIG_ACCESS` | `app.browser` | privilege.BROWSER_CONFIG_ACCESS | `back/core/authorize/privileges.catalog:11` |
| `BROWSER_CONFIG_EDIT` | `app.browser` | privilege.BROWSER_CONFIG_EDIT | `back/core/authorize/privileges.catalog:12` |
| `CALENDAR_ACCESS` | `app.calendar` | privilege.CALENDAR_ACCESS | `back/core/authorize/privileges.catalog:13` |
| `CALENDAR_EDIT` | `app.calendar` | privilege.CALENDAR_EDIT | `back/core/authorize/privileges.catalog:14` |
| `CHAT_ACCESS` | `app.chat` | privilege.CHAT_ACCESS | `back/core/authorize/privileges.catalog:15` |
| `CHAT_CALL` | `app.chat` | privilege.CHAT_CALL | `back/core/authorize/privileges.catalog:16` |
| `CHAT_IMPERSONATE` | `app.chat` | privilege.CHAT_IMPERSONATE | `back/core/authorize/privileges.catalog:17` |
| `CHAT_MANAGE` | `app.chat` | privilege.CHAT_MANAGE | `back/core/authorize/privileges.catalog:18` |
| `CHAT_SEND` | `app.chat` | privilege.CHAT_SEND | `back/core/authorize/privileges.catalog:19` |
| `CODE_ACCESS` | `app.code` | privilege.CODE_ACCESS | `back/core/authorize/privileges.catalog:20` |
| `CONNECTION_ACCESS` | `app.connection` | privilege.CONNECTION_ACCESS | `back/core/authorize/privileges.catalog:21` |
| `CONNECTION_EDIT` | `app.connection` | privilege.CONNECTION_EDIT | `back/core/authorize/privileges.catalog:22` |
| `CONSOLE_ACCESS` | `app.console` | privilege.CONSOLE_ACCESS | `back/core/authorize/privileges.catalog:23` |
| `CONSOLE_ADMIN` | `app.console` | privilege.CONSOLE_ADMIN | `back/core/authorize/privileges.catalog:24` |
| `CONTACT_ACCESS` | `app.contact` | privilege.CONTACT_ACCESS | `back/core/authorize/privileges.catalog:25` |
| `CONTACT_EDIT` | `app.contact` | privilege.CONTACT_EDIT | `back/core/authorize/privileges.catalog:26` |
| `CONVERSATION_ACCESS` | `app.conversation` | privilege.CONVERSATION_ACCESS | `back/core/authorize/privileges.catalog:27` |
| `CONVERSATION_CONTROL` | `app.conversation` | privilege.CONVERSATION_CONTROL | `back/core/authorize/privileges.catalog:28` |
| `DASHBOARD_ACCESS` | `app.dashboard` | privilege.DASHBOARD_ACCESS | `back/core/authorize/privileges.catalog:29` |
| `DATASET_ADMIN` | `app.dataset` | privilege.DATASET_ADMIN | `back/core/authorize/privileges.catalog:30` |
| `DATASET_EDIT` | `app.dataset` | privilege.DATASET_EDIT | `back/core/authorize/privileges.catalog:31` |
| `DATASET_READ` | `app.dataset` | privilege.DATASET_READ | `back/core/authorize/privileges.catalog:32` |
| `DOCUMENT_ACCESS` | `app.document` | privilege.DOCUMENT_ACCESS | `back/core/authorize/privileges.catalog:33` |
| `DOCUMENT_ADMIN` | `app.document` | privilege.DOCUMENT_ADMIN | `back/core/authorize/privileges.catalog:34` |
| `DOCUMENT_ASSIGN_ALL_USERS` | `app.document` | privilege.DOCUMENT_ASSIGN_ALL_USERS | `back/core/authorize/privileges.catalog:35` |
| `DOCUMENT_EDIT` | `app.document` | privilege.DOCUMENT_EDIT | `back/core/authorize/privileges.catalog:36` |
| `DREAM_ACCESS` | `app.dream` | privilege.DREAM_ACCESS | `back/core/authorize/privileges.catalog:37` |
| `DREAM_CONFIG_ACCESS` | `app.dream` | privilege.DREAM_CONFIG_ACCESS | `back/core/authorize/privileges.catalog:38` |
| `DREAM_EDIT` | `app.dream` | privilege.DREAM_EDIT | `back/core/authorize/privileges.catalog:39` |
| `FILE_ACCESS` | `app.file_share` | privilege.FILE_ACCESS | `back/core/authorize/privileges.catalog:40` |
| `FILE_EDIT` | `app.file_share` | privilege.FILE_EDIT | `back/core/authorize/privileges.catalog:41` |
| `FILE_INDEX_ACCESS` | `app.file_share` | privilege.FILE_INDEX_ACCESS | `back/core/authorize/privileges.catalog:42` |
| `FILE_INDEX_RUN` | `app.file_share` | privilege.FILE_INDEX_RUN | `back/core/authorize/privileges.catalog:43` |
| `GOAL_ACCESS` | `app.goal` | privilege.GOAL_ACCESS | `back/core/authorize/privileges.catalog:44` |
| `GOAL_CONFIG_ACCESS` | `app.goal` | privilege.GOAL_CONFIG_ACCESS | `back/core/authorize/privileges.catalog:45` |
| `GOAL_CONFIG_EDIT` | `app.goal` | privilege.GOAL_CONFIG_EDIT | `back/core/authorize/privileges.catalog:46` |
| `GOAL_EDIT` | `app.goal` | privilege.GOAL_EDIT | `back/core/authorize/privileges.catalog:47` |
| `HARNESS_CONFIG_ACCESS` | `app.harnesses` | privilege.HARNESS_CONFIG_ACCESS | `back/core/authorize/privileges.catalog:48` |
| `HARNESS_CONFIG_EDIT` | `app.harnesses` | privilege.HARNESS_CONFIG_EDIT | `back/core/authorize/privileges.catalog:49` |
| `INCIDENT_ACCESS` | `app.incident` | privilege.INCIDENT_ACCESS | `back/core/authorize/privileges.catalog:50` |
| `INCIDENT_EDIT` | `app.incident` | privilege.INCIDENT_EDIT | `back/core/authorize/privileges.catalog:51` |
| `INCIDENT_PURGE` | `app.incident` | privilege.INCIDENT_PURGE | `back/core/authorize/privileges.catalog:52` |
| `CONVERSATION_EXECUTOR_EVALUATION_ACCESS` | `app.lab` | privilege.CONVERSATION_EXECUTOR_EVALUATION_ACCESS | `back/core/authorize/privileges.catalog:53` |
| `CONVERSATION_EXECUTOR_EVALUATION_EDIT` | `app.lab` | privilege.CONVERSATION_EXECUTOR_EVALUATION_EDIT | `back/core/authorize/privileges.catalog:54` |
| `DISPATCHER_EVALUATION_ACCESS` | `app.lab` | privilege.DISPATCHER_EVALUATION_ACCESS | `back/core/authorize/privileges.catalog:55` |
| `DISPATCHER_EVALUATION_EDIT` | `app.lab` | privilege.DISPATCHER_EVALUATION_EDIT | `back/core/authorize/privileges.catalog:56` |
| `EVALUATION_ACCESS` | `app.lab` | privilege.EVALUATION_ACCESS | `back/core/authorize/privileges.catalog:57` |
| `EVALUATION_EDIT` | `app.lab` | privilege.EVALUATION_EDIT | `back/core/authorize/privileges.catalog:58` |
| `GOAL_TRACKING_EVALUATION_ACCESS` | `app.lab` | privilege.GOAL_TRACKING_EVALUATION_ACCESS | `back/core/authorize/privileges.catalog:59` |
| `GOAL_TRACKING_EVALUATION_EDIT` | `app.lab` | privilege.GOAL_TRACKING_EVALUATION_EDIT | `back/core/authorize/privileges.catalog:60` |
| `MEMORY_EXTRACTION_EVALUATION_ACCESS` | `app.lab` | privilege.MEMORY_EXTRACTION_EVALUATION_ACCESS | `back/core/authorize/privileges.catalog:61` |
| `MEMORY_EXTRACTION_EVALUATION_EDIT` | `app.lab` | privilege.MEMORY_EXTRACTION_EVALUATION_EDIT | `back/core/authorize/privileges.catalog:62` |
| `OUTCOME_REFLECTION_EVALUATION_ACCESS` | `app.lab` | privilege.OUTCOME_REFLECTION_EVALUATION_ACCESS | `back/core/authorize/privileges.catalog:63` |
| `OUTCOME_REFLECTION_EVALUATION_EDIT` | `app.lab` | privilege.OUTCOME_REFLECTION_EVALUATION_EDIT | `back/core/authorize/privileges.catalog:64` |
| `PLANNER_EVALUATION_ACCESS` | `app.lab` | privilege.PLANNER_EVALUATION_ACCESS | `back/core/authorize/privileges.catalog:65` |
| `PLANNER_EVALUATION_EDIT` | `app.lab` | privilege.PLANNER_EVALUATION_EDIT | `back/core/authorize/privileges.catalog:66` |
| `PROCESS_EVALUATION_ACCESS` | `app.lab` | privilege.PROCESS_EVALUATION_ACCESS | `back/core/authorize/privileges.catalog:67` |
| `PROCESS_EVALUATION_EDIT` | `app.lab` | privilege.PROCESS_EVALUATION_EDIT | `back/core/authorize/privileges.catalog:68` |
| `TASK_EXECUTOR_EVALUATION_ACCESS` | `app.lab` | privilege.TASK_EXECUTOR_EVALUATION_ACCESS | `back/core/authorize/privileges.catalog:69` |
| `TASK_EXECUTOR_EVALUATION_EDIT` | `app.lab` | privilege.TASK_EXECUTOR_EVALUATION_EDIT | `back/core/authorize/privileges.catalog:70` |
| `TOPIC_CLASSIFICATION_EVALUATION_ACCESS` | `app.lab` | privilege.TOPIC_CLASSIFICATION_EVALUATION_ACCESS | `back/core/authorize/privileges.catalog:71` |
| `TOPIC_CLASSIFICATION_EVALUATION_EDIT` | `app.lab` | privilege.TOPIC_CLASSIFICATION_EVALUATION_EDIT | `back/core/authorize/privileges.catalog:72` |
| `VOICE_EXECUTOR_EVALUATION_ACCESS` | `app.lab` | privilege.VOICE_EXECUTOR_EVALUATION_ACCESS | `back/core/authorize/privileges.catalog:73` |
| `VOICE_EXECUTOR_EVALUATION_EDIT` | `app.lab` | privilege.VOICE_EXECUTOR_EVALUATION_EDIT | `back/core/authorize/privileges.catalog:74` |
| `LLM_API_ACCESS` | `app.llm` | privilege.LLM_API_ACCESS | `back/core/authorize/privileges.catalog:75` |
| `LLM_BUDGET_ADMIN` | `app.llm` | privilege.LLM_BUDGET_ADMIN | `back/core/authorize/privileges.catalog:76` |
| `LLM_BUDGET_EDIT_OWN` | `app.llm` | privilege.LLM_BUDGET_EDIT_OWN | `back/core/authorize/privileges.catalog:77` |
| `LLM_CALL_ACCESS` | `app.llm` | privilege.LLM_CALL_ACCESS | `back/core/authorize/privileges.catalog:78` |
| `LLM_CALL_CONTROL` | `app.llm` | privilege.LLM_CALL_CONTROL | `back/core/authorize/privileges.catalog:79` |
| `LLM_CALL_PURGE` | `app.llm` | privilege.LLM_CALL_PURGE | `back/core/authorize/privileges.catalog:80` |
| `LLM_MODEL_ACCESS` | `app.llm` | privilege.LLM_MODEL_ACCESS | `back/core/authorize/privileges.catalog:81` |
| `LLM_MODEL_EDIT` | `app.llm` | privilege.LLM_MODEL_EDIT | `back/core/authorize/privileges.catalog:82` |
| `LLM_PROFILE_ACCESS` | `app.llm` | privilege.LLM_PROFILE_ACCESS | `back/core/authorize/privileges.catalog:83` |
| `LLM_PROFILE_EDIT` | `app.llm` | privilege.LLM_PROFILE_EDIT | `back/core/authorize/privileges.catalog:84` |
| `LLM_PROVIDER_ACCESS` | `app.llm` | privilege.LLM_PROVIDER_ACCESS | `back/core/authorize/privileges.catalog:85` |
| `LLM_PROVIDER_EDIT` | `app.llm` | privilege.LLM_PROVIDER_EDIT | `back/core/authorize/privileges.catalog:86` |
| `MCP_API_ACCESS` | `app.mcp` | privilege.MCP_API_ACCESS | `back/core/authorize/privileges.catalog:87` |
| `MEMORY_ACCESS` | `app.memory` | privilege.MEMORY_ACCESS | `back/core/authorize/privileges.catalog:88` |
| `MEMORY_ADMIN` | `app.memory` | privilege.MEMORY_ADMIN | `back/core/authorize/privileges.catalog:89` |
| `MEMORY_CONFIG_ACCESS` | `app.memory` | privilege.MEMORY_CONFIG_ACCESS | `back/core/authorize/privileges.catalog:90` |
| `MEMORY_CONFIG_EDIT` | `app.memory` | privilege.MEMORY_CONFIG_EDIT | `back/core/authorize/privileges.catalog:91` |
| `MEMORY_EDIT` | `app.memory` | privilege.MEMORY_EDIT | `back/core/authorize/privileges.catalog:92` |
| `MESSAGING_CONFIG_ACCESS` | `app.messenger` | privilege.MESSAGING_CONFIG_ACCESS | `back/core/authorize/privileges.catalog:93` |
| `MESSAGING_CONFIG_EDIT` | `app.messenger` | privilege.MESSAGING_CONFIG_EDIT | `back/core/authorize/privileges.catalog:94` |
| `PLUGIN_ACCESS` | `app.plugin` | privilege.PLUGIN_ACCESS | `back/core/authorize/privileges.catalog:95` |
| `PLUGIN_EDIT` | `app.plugin` | privilege.PLUGIN_EDIT | `back/core/authorize/privileges.catalog:96` |
| `PROCESS_ADMIN` | `app.process` | privilege.PROCESS_ADMIN | `back/core/authorize/privileges.catalog:97` |
| `PROCESS_CONFIG_ACCESS` | `app.process` | privilege.PROCESS_CONFIG_ACCESS | `back/core/authorize/privileges.catalog:98` |
| `PROCESS_CONFIG_EDIT` | `app.process` | privilege.PROCESS_CONFIG_EDIT | `back/core/authorize/privileges.catalog:99` |
| `PROCESS_EDIT` | `app.process` | privilege.PROCESS_EDIT | `back/core/authorize/privileges.catalog:100` |
| `PROCESS_LAUNCH` | `app.process` | privilege.PROCESS_LAUNCH | `back/core/authorize/privileges.catalog:101` |
| `PROCESS_READ` | `app.process` | privilege.PROCESS_READ | `back/core/authorize/privileges.catalog:102` |
| `PERMISSION_ACCESS` | `app.services` | privilege.PERMISSION_ACCESS | `back/core/authorize/privileges.catalog:103` |
| `PERMISSION_DECIDE` | `app.services` | privilege.PERMISSION_DECIDE | `back/core/authorize/privileges.catalog:104` |
| `PERMISSION_REVOKE` | `app.services` | privilege.PERMISSION_REVOKE | `back/core/authorize/privileges.catalog:105` |
| `SERVICE_ACCESS` | `app.services` | privilege.SERVICE_ACCESS | `back/core/authorize/privileges.catalog:106` |
| `SERVICE_EDIT` | `app.services` | privilege.SERVICE_EDIT | `back/core/authorize/privileges.catalog:107` |
| `SKILL_ACCESS` | `app.skill` | privilege.SKILL_ACCESS | `back/core/authorize/privileges.catalog:108` |
| `SKILL_ASSIGN` | `app.skill` | privilege.SKILL_ASSIGN | `back/core/authorize/privileges.catalog:109` |
| `SKILL_EDIT` | `app.skill` | privilege.SKILL_EDIT | `back/core/authorize/privileges.catalog:110` |
| `TASK_ACCESS` | `app.task` | privilege.TASK_ACCESS | `back/core/authorize/privileges.catalog:111` |
| `TASK_CONFIG_ACCESS` | `app.task` | privilege.TASK_CONFIG_ACCESS | `back/core/authorize/privileges.catalog:112` |
| `TASK_CONFIG_EDIT` | `app.task` | privilege.TASK_CONFIG_EDIT | `back/core/authorize/privileges.catalog:113` |
| `TASK_EDIT` | `app.task` | privilege.TASK_EDIT | `back/core/authorize/privileges.catalog:114` |
| `TASK_PURGE` | `app.task` | privilege.TASK_PURGE | `back/core/authorize/privileges.catalog:115` |
| `TOPIC_ACCESS` | `app.topic` | privilege.TOPIC_ACCESS | `back/core/authorize/privileges.catalog:116` |
| `TOPIC_EDIT` | `app.topic` | privilege.TOPIC_EDIT | `back/core/authorize/privileges.catalog:117` |
| `VOICE_CONFIG_ACCESS` | `app.voice` | privilege.VOICE_CONFIG_ACCESS | `back/core/authorize/privileges.catalog:118` |
| `VOICE_CONFIG_EDIT` | `app.voice` | privilege.VOICE_CONFIG_EDIT | `back/core/authorize/privileges.catalog:119` |
| `VOICE_HISTORY_ACCESS` | `app.voice` | privilege.VOICE_HISTORY_ACCESS | `back/core/authorize/privileges.catalog:120` |
| `VOICE_HISTORY_CONTROL` | `app.voice` | privilege.VOICE_HISTORY_CONTROL | `back/core/authorize/privileges.catalog:121` |
| `MAIL_ACCESS` | `bridge.mail` | privilege.MAIL_ACCESS | `back/core/authorize/privileges.catalog:122` |
| `MAIL_EDIT` | `bridge.mail` | privilege.MAIL_EDIT | `back/core/authorize/privileges.catalog:123` |
| `MANAGE_ASSIGNMENT` | `core.authorize` | privilege.MANAGE_ASSIGNMENT | `back/core/authorize/privileges.catalog:124` |
| `MANAGE_PRIVILEGE` | `core.authorize` | privilege.MANAGE_PRIVILEGE | `back/core/authorize/privileges.catalog:125` |
| `MANAGE_ROLE` | `core.authorize` | privilege.MANAGE_ROLE | `back/core/authorize/privileges.catalog:126` |
| `READ_ASSIGNMENT` | `core.authorize` | privilege.READ_ASSIGNMENT | `back/core/authorize/privileges.catalog:127` |
| `READ_PRIVILEGE` | `core.authorize` | privilege.READ_PRIVILEGE | `back/core/authorize/privileges.catalog:128` |
| `READ_ROLE` | `core.authorize` | privilege.READ_ROLE | `back/core/authorize/privileges.catalog:129` |
| `INSTRUCTION_CONFIG_ACCESS` | `core.params` | privilege.INSTRUCTION_CONFIG_ACCESS | `back/core/authorize/privileges.catalog:130` |
| `INSTRUCTION_CONFIG_EDIT` | `core.params` | privilege.INSTRUCTION_CONFIG_EDIT | `back/core/authorize/privileges.catalog:131` |
| `LANGUAGE_CONFIG_ACCESS` | `core.params` | privilege.LANGUAGE_CONFIG_ACCESS | `back/core/authorize/privileges.catalog:132` |
| `LANGUAGE_CONFIG_EDIT` | `core.params` | privilege.LANGUAGE_CONFIG_EDIT | `back/core/authorize/privileges.catalog:133` |
| `LOG_CONFIG_ACCESS` | `core.params` | privilege.LOG_CONFIG_ACCESS | `back/core/authorize/privileges.catalog:134` |
| `LOG_CONFIG_EDIT` | `core.params` | privilege.LOG_CONFIG_EDIT | `back/core/authorize/privileges.catalog:135` |
| `PARAMS_ACCESS` | `core.params` | privilege.PARAMS_ACCESS | `back/core/authorize/privileges.catalog:136` |
| `PARAMS_EDIT` | `core.params` | privilege.PARAMS_EDIT | `back/core/authorize/privileges.catalog:137` |
| `SEARCH_CONFIG_ACCESS` | `core.params` | privilege.SEARCH_CONFIG_ACCESS | `back/core/authorize/privileges.catalog:138` |
| `SEARCH_CONFIG_EDIT` | `core.params` | privilege.SEARCH_CONFIG_EDIT | `back/core/authorize/privileges.catalog:139` |
| `TEAM_ACCESS` | `core.team` | privilege.TEAM_ACCESS | `back/core/authorize/privileges.catalog:140` |
| `TEAM_EDIT` | `core.team` | privilege.TEAM_EDIT | `back/core/authorize/privileges.catalog:141` |
| `TEAM_MEMBERS_EDIT` | `core.team` | privilege.TEAM_MEMBERS_EDIT | `back/core/authorize/privileges.catalog:142` |
| `CREATE_USER` | `core.user` | privilege.CREATE_USER | `back/core/authorize/privileges.catalog:143` |
| `DELETE_USER` | `core.user` | privilege.DELETE_USER | `back/core/authorize/privileges.catalog:144` |
| `READ_USER` | `core.user` | privilege.READ_USER | `back/core/authorize/privileges.catalog:145` |
| `UPDATE_USER` | `core.user` | privilege.UPDATE_USER | `back/core/authorize/privileges.catalog:146` |

## Pages frontend

| Route indicative | Module | Source |
|---|---|---|
| `/agent` | `app/index` | `front/app/index/pages/agent.vue` |
| `/authorize` | `core/authorize` | `front/core/authorize/pages/index.vue` |
| `/authorize/profile` | `core/authorize` | `front/core/authorize/pages/profile.vue` |
| `/browser/settings` | `app/browser` | `front/app/browser/pages/settings.vue` |
| `/calendar` | `app/calendar` | `front/app/calendar/pages/index.vue` |
| `/chat` | `app/chat` | `front/app/chat/pages/index.vue` |
| `/connection/calendars` | `app/connection` | `front/app/connection/pages/calendars.vue` |
| `/connection/mail` | `app/connection` | `front/app/connection/pages/mail.vue` |
| `/connection/oauth-callback` | `app/connection` | `front/app/connection/pages/oauth-callback.vue` |
| `/connection/permissions` | `app/connection` | `front/app/connection/pages/legacy-permissions.vue` |
| `/console/executor` | `app/console` | `front/app/console/pages/executor.vue` |
| `/dataset/:id?` | `app/dataset` | `front/app/dataset/pages/[[id]].vue` |
| `/documents` | `app/document` | `front/app/document/pages/documents.vue` |
| `/documents/folders/:id` | `app/document` | `front/app/document/pages/folders/[id].vue` |
| `/dream` | `app/dream` | `front/app/dream/pages/index.vue` |
| `/files` | `app/file_share` | `front/app/file_share/pages/index.vue` |
| `/goal` | `app/goal` | `front/app/goal/pages/index.vue` |
| `/graphic-reference` | `app/index` | `front/app/index/pages/graphic-reference.vue` |
| `/harnesses/:id` | `app/harnesses` | `front/app/harnesses/pages/[id].vue` |
| `/incident` | `app/incident` | `front/app/incident/pages/index.vue` |
| `/index` | `app/index` | `front/app/index/pages/index.vue` |
| `/index/:all(.*)*` | `app/index` | `front/app/index/pages/[...all].vue` |
| `/index/about` | `app/index` | `front/app/index/pages/about.vue` |
| `/index/dashboard` | `app/index` | `front/app/index/pages/dashboard.vue` |
| `/index/license` | `app/index` | `front/app/index/pages/license.vue` |
| `/index/welcome` | `app/index` | `front/app/index/pages/welcome.vue` |
| `/lab` | `app/lab` | `front/app/lab/pages/index.vue` |
| `/lab/:section` | `app/lab` | `front/app/lab/pages/[section].vue` |
| `/lab/ai-evaluations` | `app/lab` | `front/app/lab/pages/ai-evaluations.vue` |
| `/lab/processes` | `app/lab` | `front/app/lab/pages/processes.vue` |
| `/llm` | `app/llm` | `front/app/llm/pages/index.vue` |
| `/llm/calls` | `app/llm` | `front/app/llm/pages/calls.vue` |
| `/llm/usage` | `app/llm` | `front/app/llm/pages/usage.vue` |
| `/memory` | `app/memory` | `front/app/memory/pages/index.vue` |
| `/memory/contacts` | `app/memory` | `front/app/memory/pages/contacts.vue` |
| `/memory/documents` | `app/document` | `front/app/document/pages/legacy-documents.vue` |
| `/params` | `core/params` | `front/core/params/pages/index.vue` |
| `/params/:section` | `core/params` | `front/core/params/pages/[section].vue` |
| `/params/files` | `app/file_share` | `front/app/file_share/pages/settings.vue` |
| `/params/harnesses/:provider` | `core/params` | `front/core/params/pages/harnesses/[provider].vue` |
| `/permissions` | `app/connection` | `front/app/connection/pages/permissions.vue` |
| `/plugin` | `app/plugin` | `front/app/plugin/pages/index.vue` |
| `/process` | `app/process` | `front/app/process/pages/index.vue` |
| `/process/external/:id` | `app/process` | `front/app/process/pages/external/[id].vue` |
| `/process/internal/:code` | `app/process` | `front/app/process/pages/internal/[code].vue` |
| `/process/internal/run/:id` | `app/process` | `front/app/process/pages/internal/run/[id].vue` |
| `/process/new-external` | `app/process` | `front/app/process/pages/new-external.vue` |
| `/process/new-internal` | `app/process` | `front/app/process/pages/new-internal.vue` |
| `/services` | `app/index` | `front/app/index/pages/services.vue` |
| `/skill` | `app/skill` | `front/app/skill/pages/index.vue` |
| `/task` | `app/index` | `front/app/index/pages/task.vue` |
| `/team` | `core/team` | `front/core/team/pages/index.vue` |
| `/tool-inventory` | `app/index` | `front/app/index/pages/tool-inventory.vue` |
| `/tools` | `app/services` | `front/app/services/pages/legacy.vue` |
| `/topic` | `app/topic` | `front/app/topic/pages/index.vue` |
| `/topic/:id` | `app/topic` | `front/app/topic/pages/[id].vue` |
| `/user/invitation` | `core/user` | `front/core/user/pages/invitation.vue` |
| `/user/login` | `core/user` | `front/core/user/pages/login.vue` |
| `/user/register` | `core/user` | `front/core/user/pages/register.vue` |
| `/user/tokens` | `core/user` | `front/core/user/pages/tokens.vue` |
| `/users` | `core/user` | `front/core/user/pages/users.vue` |

## Configuration

- Settings déclarés : 38.
- Variables dans `.env.example` : 51.
- Settings sans entrée `.env.example` : —.
- Entrées `.env.example` sans champ direct dans `Settings` : `BROWSER_EXECUTOR_CPUS`, `BROWSER_EXECUTOR_MEMORY_LIMIT`, `DEV_DEBUGPY_PORT`, `DEV_HOST_USER_ID`, `POSTGRES_MODE`, `SSH_EXECUTOR_CPUS`, `SSH_EXECUTOR_MEMORY_LIMIT`, `TZ`, `WEBRTC_TURN_CPUS`, `WEBRTC_TURN_IMAGE`, `WEBRTC_TURN_MAX_PORT`, `WEBRTC_TURN_MEMORY_LIMIT`, `WEBRTC_TURN_MIN_PORT`.
