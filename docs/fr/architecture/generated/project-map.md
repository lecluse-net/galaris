<p align="right"><strong>Français</strong> · <a href="../../../en/architecture/generated/project-map.md">English</a></p>

# Cartographie générée de Galaris

> Généré par `back-python/scripts/project_context.py`. Ne pas modifier à la main.

Cette vue est un index statique du code, pas une spécification métier. Les contrats et
tests restent l’autorité sur le comportement.

## Résumé

- 76 modules backend déclarés ;
- 38 modules frontend déclarés ;
- 623 arêtes de dépendance backend ;
- 239 arêtes de dépendance frontend ;
- 285 arêtes entre domaines `app`/`bridge` ;
- 30 paires de domaines directement bidirectionnelles ;
- 1 composantes fortement connexes ;
- 0 paires frontend directement bidirectionnelles ;
- 847 handlers HTTP/WebSocket détectés ;
- 225 tables SQLAlchemy détectées ;
- 304 outils MCP natifs détectés ;
- 64 pages Vue détectées.

## Modules backend

| Module | Couche | Conditionnel | Existe | Capacités |
|---|---|---:|---:|---|
| `core.user` | core | non | oui | `i18n/`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `core.team` | core | non | oui | `contracts.py`, `models.py`, `privileges.py`, `router.py`, `tests/` |
| `core.authorize` | core | non | oui | `i18n/`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `core.params` | core | non | oui | `i18n/`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `core.dbadmin` | core | non | oui | `contracts.py`, `models.py`, `tests/` |
| `core.storage` | core | non | oui | `models.py`, `tests/` |
| `app.incident` | app | non | oui | `contracts.py`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.services` | app | non | oui | `contracts.py`, `facade.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.plugin` | app | non | oui | `contracts.py`, `facade.py`, `models.py`, `privileges.py`, `router.py`, `tests/` |
| `app.documentation` | app | non | oui | `contracts.py`, `facade.py`, `models.py`, `tests/` |
| `app.agent` | app | non | oui | `contracts.py`, `facade.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.share` | app | non | oui | `contracts.py`, `models.py`, `tests/` |
| `app.harness` | app | non | oui | `tests/` |
| `app.harnesses` | app | non | oui | `contracts.py`, `facade.py`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.connection` | app | non | oui | `facade.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.calendar` | app | non | oui | `contracts.py`, `facade.py`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.skill` | app | non | oui | `contracts.py`, `i18n/`, `interface.py`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.webhook` | app | non | oui | `i18n/`, `router.py`, `schemas.py`, `tests/` |
| `app.llm` | app | non | oui | `contracts.py`, `facade.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.topic` | app | non | oui | `i18n/`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.document` | app | non | oui | `contracts.py`, `facade.py`, `i18n/`, `interface.py`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.memory` | app | non | oui | `contracts.py`, `facade.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.contact` | app | non | oui | `contracts.py`, `facade.py`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.dream` | app | non | oui | `contracts.py`, `i18n/`, `interface.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.work` | app | non | oui | `facade.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.goal` | app | non | oui | `facade.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.project` | app | non | oui | `facade.py`, `mcp.py`, `models.py`, `privileges.py`, `tests/` |
| `app.dashboard` | app | non | oui | `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.lab` | app | non | oui | `contracts.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.messenger` | app | non | oui | `contracts.py`, `facade.py`, `i18n/`, `interface.py`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.chat` | app | non | oui | `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.conversation` | app | non | oui | `contracts.py`, `facade.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.browser` | app | non | oui | `i18n/`, `mcp.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.image` | app | non | oui | `i18n/`, `mcp.py`, `router.py`, `schemas.py`, `tests/` |
| `app.audio` | app | non | oui | `i18n/`, `mcp.py`, `privileges.py`, `tests/` |
| `app.onboarding` | app | non | oui | `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.voice` | app | non | oui | `facade.py`, `i18n/`, `interface.py`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.file_share` | app | non | oui | `facade.py`, `i18n/`, `interface.py`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `tests/` |
| `app.dataset` | app | non | oui | `contracts.py`, `facade.py`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `tests/` |
| `app.console` | app | non | oui | `contracts.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.code` | app | non | oui | `contracts.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.process` | app | non | oui | `facade.py`, `i18n/`, `interface.py`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `app.multimedia` | app | non | oui | `mcp.py`, `models.py`, `router.py`, `tests/` |
| `app.mcp` | app | non | oui | `i18n/`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `bridge.n8n` | bridge | non | oui | `router.py`, `schemas.py`, `tests/` |
| `bridge.code_server` | bridge | non | oui | — |
| `bridge.mail` | bridge | non | oui | `contracts.py`, `i18n/`, `mcp.py`, `models.py`, `privileges.py`, `router.py`, `schemas.py`, `tests/` |
| `bridge.calendar` | bridge | non | oui | — |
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
| `core/params` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `presentation.ts`, `services`, `stores` | 2 |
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
| `app/work` | oui | `components`, `i18n.ts`, `navigation.ts`, `services`, `stores` | 0 |
| `app/conversation` | oui | `components`, `i18n.ts`, `services` | 0 |
| `app/chat` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `services`, `stores` | 1 |
| `app/voice` | oui | `components`, `i18n.ts`, `services` | 0 |
| `app/dream` | oui | `i18n.ts`, `navigation.ts`, `pages`, `services` | 1 |
| `app/topic` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `services` | 2 |
| `app/goal` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `presentation.ts`, `services`, `stores` | 1 |
| `app/project` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `presentation.ts` | 4 |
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
| `bridge/ollama` | oui | `i18n.ts` | 0 |

## Dépendances backend inter-modules

| Source | Cible | Fichiers |
|---|---|---|
| `app.agent` | `app.file_share` | `back-python/app/agent/mcp.py`, `back-python/app/agent/resource_facade.py` |
| `app.agent` | `app.image` | `back-python/app/agent/avatar_generation.py`, `back-python/app/agent/input_analysis.py` |
| `app.agent` | `app.llm` | `back-python/app/agent/admin_service.py`, `back-python/app/agent/agent_service.py`, `back-python/app/agent/avatar_generation.py`, `back-python/app/agent/conversation_dispatch.py`, `back-python/app/agent/dispatcher.py`, `back-python/app/agent/facade.py`, `back-python/app/agent/janus.py`, `back-python/app/agent/model_resolver.py`, `back-python/app/agent/models.py`, `back-python/app/agent/openai_router.py`, `back-python/app/agent/planner_service.py`, `back-python/app/agent/realtime.py`, `back-python/app/agent/router.py`, `back-python/app/agent/tools.py` |
| `app.agent` | `app.messenger` | `back-python/app/agent/planner_service.py` |
| `app.agent` | `app.process` | `back-python/app/agent/janus.py`, `back-python/app/agent/openai_router.py`, `back-python/app/agent/realtime.py` |
| `app.agent` | `app.services` | `back-python/app/agent/admin_authorization.py`, `back-python/app/agent/agent_service.py`, `back-python/app/agent/defaults.py`, `back-python/app/agent/executor_service.py`, `back-python/app/agent/facade.py`, `back-python/app/agent/mcp.py`, `back-python/app/agent/planner_service.py`, `back-python/app/agent/realtime.py` |
| `app.agent` | `app.share` | `back-python/app/agent/share_directory.py` |
| `app.agent` | `app.skill` | `back-python/app/agent/__init__.py`, `back-python/app/agent/agent_service.py`, `back-python/app/agent/defaults.py`, `back-python/app/agent/facade.py`, `back-python/app/agent/models.py` |
| `app.agent` | `core.authorize` | `back-python/app/agent/admin_authorization.py`, `back-python/app/agent/agent_service.py`, `back-python/app/agent/assertions.py`, `back-python/app/agent/avatar_generation.py`, `back-python/app/agent/defaults.py`, `back-python/app/agent/dialogue_service.py`, `back-python/app/agent/management_scope.py`, `back-python/app/agent/openai_router.py`, `back-python/app/agent/openai_service.py`, `back-python/app/agent/router.py`, `back-python/app/agent/team_router.py` |
| `app.agent` | `core.database` | `back-python/app/agent/admin_authorization.py`, `back-python/app/agent/admin_service.py`, `back-python/app/agent/agent_group_service.py`, `back-python/app/agent/agent_service.py`, `back-python/app/agent/authorization.py`, `back-python/app/agent/avatar_generation.py`, `back-python/app/agent/avatars.py`, `back-python/app/agent/defaults.py`, `back-python/app/agent/dialogue_service.py`, `back-python/app/agent/facade.py`, `back-python/app/agent/janus.py`, `back-python/app/agent/management_scope.py`, `back-python/app/agent/mcp.py`, `back-python/app/agent/models.py`, `back-python/app/agent/openai_service.py`, `back-python/app/agent/planner_service.py`, `back-python/app/agent/resource_facade.py`, `back-python/app/agent/router.py`, `back-python/app/agent/selection.py`, `back-python/app/agent/share_directory.py`, `back-python/app/agent/team_directory.py`, `back-python/app/agent/team_router.py`, `back-python/app/agent/title_service.py` |
| `app.agent` | `core.dbadmin` | `back-python/app/agent/dbadmin.py`, `back-python/app/agent/defaults.py`, `back-python/app/agent/html_migration.py` |
| `app.agent` | `core.failure_journal` | `back-python/app/agent/facade.py` |
| `app.agent` | `core.i18n` | `back-python/app/agent/agent_service.py`, `back-python/app/agent/contracts.py`, `back-python/app/agent/dialogue_service.py`, `back-python/app/agent/dispatcher.py`, `back-python/app/agent/dispatcher_service.py`, `back-python/app/agent/executor_service.py`, `back-python/app/agent/janus.py`, `back-python/app/agent/model_resolver.py`, `back-python/app/agent/openai_router.py`, `back-python/app/agent/openai_schemas.py`, `back-python/app/agent/openai_service.py`, `back-python/app/agent/planner_service.py`, `back-python/app/agent/router.py`, `back-python/app/agent/tools.py` |
| `app.agent` | `core.params` | `back-python/app/agent/defaults.py`, `back-python/app/agent/dialogue_service.py`, `back-python/app/agent/dispatcher.py`, `back-python/app/agent/executor_service.py`, `back-python/app/agent/facade.py`, `back-python/app/agent/instructions.py`, `back-python/app/agent/janus.py`, `back-python/app/agent/planner_collection.py`, `back-python/app/agent/planner_contracts.py`, `back-python/app/agent/planner_service.py`, `back-python/app/agent/realtime.py`, `back-python/app/agent/registry.py` |
| `app.agent` | `core.team` | `back-python/app/agent/admin_authorization.py`, `back-python/app/agent/admin_service.py`, `back-python/app/agent/agent_group_service.py`, `back-python/app/agent/agent_service.py`, `back-python/app/agent/dialogue_service.py`, `back-python/app/agent/management_scope.py`, `back-python/app/agent/mcp.py`, `back-python/app/agent/models.py`, `back-python/app/agent/selection.py`, `back-python/app/agent/share_directory.py`, `back-python/app/agent/team_directory.py`, `back-python/app/agent/team_router.py` |
| `app.agent` | `core.user` | `back-python/app/agent/admin_authorization.py`, `back-python/app/agent/admin_service.py`, `back-python/app/agent/agent_service.py`, `back-python/app/agent/avatar_generation.py`, `back-python/app/agent/dbadmin.py`, `back-python/app/agent/defaults.py`, `back-python/app/agent/dialogue_service.py`, `back-python/app/agent/janus.py`, `back-python/app/agent/management_scope.py`, `back-python/app/agent/models.py`, `back-python/app/agent/openai_service.py`, `back-python/app/agent/router.py`, `back-python/app/agent/share_directory.py`, `back-python/app/agent/team_directory.py` |
| `app.agent` | `core.util` | `back-python/app/agent/avatar_generation.py`, `back-python/app/agent/contact_discovery.py`, `back-python/app/agent/context.py`, `back-python/app/agent/contracts.py`, `back-python/app/agent/dispatcher.py`, `back-python/app/agent/html_migration.py`, `back-python/app/agent/models.py`, `back-python/app/agent/openai_service.py`, `back-python/app/agent/planner_service.py`, `back-python/app/agent/realtime.py`, `back-python/app/agent/router.py`, `back-python/app/agent/schemas.py` |
| `app.audio` | `app.file_share` | `back-python/app/audio/file_transcript.py`, `back-python/app/audio/mcp.py` |
| `app.audio` | `app.llm` | `back-python/app/audio/mcp.py`, `back-python/app/audio/summary_service.py` |
| `app.audio` | `app.messenger` | `back-python/app/audio/mcp.py` |
| `app.audio` | `app.services` | `back-python/app/audio/mcp.py` |
| `app.audio` | `app.work` | `back-python/app/audio/summary_service.py` |
| `app.audio` | `bridge.youtube` | `back-python/app/audio/mcp.py` |
| `app.audio` | `core.i18n` | `back-python/app/audio/mcp.py` |
| `app.audio` | `core.params` | `back-python/app/audio/summary_service.py` |
| `app.browser` | `app.connection` | `back-python/app/browser/network.py`, `back-python/app/browser/router.py`, `back-python/app/browser/service.py` |
| `app.browser` | `app.file_share` | `back-python/app/browser/__init__.py`, `back-python/app/browser/mcp.py` |
| `app.browser` | `app.messenger` | `back-python/app/browser/network.py` |
| `app.browser` | `app.services` | `back-python/app/browser/mcp.py`, `back-python/app/browser/network.py`, `back-python/app/browser/service.py` |
| `app.browser` | `core.authorize` | `back-python/app/browser/router.py` |
| `app.browser` | `core.i18n` | `back-python/app/browser/mcp.py`, `back-python/app/browser/network.py` |
| `app.browser` | `core.params` | `back-python/app/browser/mcp.py`, `back-python/app/browser/service.py` |
| `app.browser` | `core.preview` | `back-python/app/browser/__init__.py`, `back-python/app/browser/service.py` |
| `app.browser` | `core.secrets` | `back-python/app/browser/router.py`, `back-python/app/browser/service.py` |
| `app.browser` | `core.settings` | `back-python/app/browser/service.py` |
| `app.browser` | `core.user` | `back-python/app/browser/__init__.py`, `back-python/app/browser/service.py` |
| `app.calendar` | `app.agent` | `back-python/app/calendar/__init__.py`, `back-python/app/calendar/context.py`, `back-python/app/calendar/dispatch.py`, `back-python/app/calendar/router.py`, `back-python/app/calendar/service.py`, `back-python/app/calendar/store.py` |
| `app.calendar` | `app.connection` | `back-python/app/calendar/__init__.py`, `back-python/app/calendar/awareness.py`, `back-python/app/calendar/connection_diagnostics.py`, `back-python/app/calendar/dbadmin.py`, `back-python/app/calendar/dispatch.py`, `back-python/app/calendar/resources.py`, `back-python/app/calendar/router.py`, `back-python/app/calendar/service.py`, `back-python/app/calendar/store.py`, `back-python/app/calendar/sync_progress.py`, `back-python/app/calendar/synchronization.py` |
| `app.calendar` | `app.contact` | `back-python/app/calendar/__init__.py`, `back-python/app/calendar/service.py` |
| `app.calendar` | `app.file_share` | `back-python/app/calendar/__init__.py` |
| `app.calendar` | `app.memory` | `back-python/app/calendar/awareness.py`, `back-python/app/calendar/context.py`, `back-python/app/calendar/mcp.py` |
| `app.calendar` | `app.process` | `back-python/app/calendar/dispatch.py`, `back-python/app/calendar/mcp.py`, `back-python/app/calendar/router.py`, `back-python/app/calendar/service.py` |
| `app.calendar` | `app.services` | `back-python/app/calendar/__init__.py`, `back-python/app/calendar/connection_diagnostics.py`, `back-python/app/calendar/dbadmin.py`, `back-python/app/calendar/mcp.py`, `back-python/app/calendar/resources.py`, `back-python/app/calendar/service.py`, `back-python/app/calendar/synchronization.py` |
| `app.calendar` | `core.authorize` | `back-python/app/calendar/router.py` |
| `app.calendar` | `core.database` | `back-python/app/calendar/connection_diagnostics.py`, `back-python/app/calendar/contact_links.py`, `back-python/app/calendar/dispatch.py`, `back-python/app/calendar/maintenance.py`, `back-python/app/calendar/models.py`, `back-python/app/calendar/resources.py`, `back-python/app/calendar/router.py`, `back-python/app/calendar/service.py`, `back-python/app/calendar/store.py`, `back-python/app/calendar/sync_progress.py`, `back-python/app/calendar/synchronization.py` |
| `app.calendar` | `core.dbadmin` | `back-python/app/calendar/dbadmin.py` |
| `app.calendar` | `core.params` | `back-python/app/calendar/context.py`, `back-python/app/calendar/service.py` |
| `app.calendar` | `core.user` | `back-python/app/calendar/router.py` |
| `app.calendar` | `core.util` | `back-python/app/calendar/crypto.py` |
| `app.chat` | `app.agent` | `back-python/app/chat/assertions.py`, `back-python/app/chat/document_conversation.py`, `back-python/app/chat/events.py`, `back-python/app/chat/router.py`, `back-python/app/chat/schemas.py` |
| `app.chat` | `app.browser` | `back-python/app/chat/router.py`, `back-python/app/chat/thumbnail_service.py` |
| `app.chat` | `app.code` | `back-python/app/chat/events.py`, `back-python/app/chat/router.py` |
| `app.chat` | `app.conversation` | `back-python/app/chat/desktop_screen.py`, `back-python/app/chat/document_previews.py`, `back-python/app/chat/events.py`, `back-python/app/chat/mcp.py`, `back-python/app/chat/mcp_apps.py`, `back-python/app/chat/router.py`, `back-python/app/chat/schemas.py` |
| `app.chat` | `app.document` | `back-python/app/chat/document_conversation.py` |
| `app.chat` | `app.file_share` | `back-python/app/chat/mcp.py`, `back-python/app/chat/router.py` |
| `app.chat` | `app.messenger` | `back-python/app/chat/assertions.py`, `back-python/app/chat/desktop_screen.py`, `back-python/app/chat/document_conversation.py`, `back-python/app/chat/document_previews.py`, `back-python/app/chat/draft_service.py`, `back-python/app/chat/events.py`, `back-python/app/chat/mcp_apps.py`, `back-python/app/chat/provider.py`, `back-python/app/chat/push_service.py`, `back-python/app/chat/router.py`, `back-python/app/chat/schemas.py`, `back-python/app/chat/storage.py`, `back-python/app/chat/thumbnail_service.py` |
| `app.chat` | `app.services` | `back-python/app/chat/mcp.py`, `back-python/app/chat/router.py`, `back-python/app/chat/schemas.py` |
| `app.chat` | `app.topic` | `back-python/app/chat/router.py` |
| `app.chat` | `app.voice` | `back-python/app/chat/events.py`, `back-python/app/chat/router.py`, `back-python/app/chat/webrtc.py` |
| `app.chat` | `core.authorize` | `back-python/app/chat/assertions.py`, `back-python/app/chat/dbadmin.py`, `back-python/app/chat/events.py`, `back-python/app/chat/router.py`, `back-python/app/chat/webrtc.py` |
| `app.chat` | `core.database` | `back-python/app/chat/desktop_screen.py`, `back-python/app/chat/document_conversation.py`, `back-python/app/chat/draft_service.py`, `back-python/app/chat/emoji_service.py`, `back-python/app/chat/events.py`, `back-python/app/chat/mcp_apps.py`, `back-python/app/chat/models.py`, `back-python/app/chat/push_service.py`, `back-python/app/chat/router.py`, `back-python/app/chat/storage.py`, `back-python/app/chat/thumbnail_service.py`, `back-python/app/chat/webrtc.py` |
| `app.chat` | `core.dbadmin` | `back-python/app/chat/dbadmin.py` |
| `app.chat` | `core.i18n` | `back-python/app/chat/router.py` |
| `app.chat` | `core.params` | `back-python/app/chat/dbadmin.py`, `back-python/app/chat/push_service.py`, `back-python/app/chat/router.py`, `back-python/app/chat/storage.py`, `back-python/app/chat/thumbnail_service.py` |
| `app.chat` | `core.scheduling` | `back-python/app/chat/__init__.py` |
| `app.chat` | `core.settings` | `back-python/app/chat/storage.py`, `back-python/app/chat/webrtc.py` |
| `app.chat` | `core.storage` | `back-python/app/chat/draft_service.py`, `back-python/app/chat/router.py`, `back-python/app/chat/storage.py` |
| `app.chat` | `core.user` | `back-python/app/chat/desktop_screen.py`, `back-python/app/chat/document_conversation.py`, `back-python/app/chat/draft_service.py`, `back-python/app/chat/events.py`, `back-python/app/chat/router.py`, `back-python/app/chat/webrtc.py` |
| `app.chat` | `core.util` | `back-python/app/chat/desktop_screen.py`, `back-python/app/chat/push_service.py`, `back-python/app/chat/router.py`, `back-python/app/chat/storage.py`, `back-python/app/chat/thumbnail_service.py` |
| `app.code` | `core.authorize` | `back-python/app/code/gateway.py`, `back-python/app/code/lifecycle.py`, `back-python/app/code/router.py`, `back-python/app/code/service.py` |
| `app.code` | `core.database` | `back-python/app/code/gateway.py`, `back-python/app/code/lifecycle.py`, `back-python/app/code/models.py`, `back-python/app/code/resource_facade.py`, `back-python/app/code/router.py`, `back-python/app/code/runtime_configuration.py`, `back-python/app/code/service.py` |
| `app.code` | `core.settings` | `back-python/app/code/gateway.py`, `back-python/app/code/service.py` |
| `app.code` | `core.user` | `back-python/app/code/lifecycle.py`, `back-python/app/code/router.py`, `back-python/app/code/service.py` |
| `app.connection` | `app.agent` | `back-python/app/connection/admin_service.py`, `back-python/app/connection/agent_admin_mcp.py`, `back-python/app/connection/connection_service.py`, `back-python/app/connection/function_permissions.py`, `back-python/app/connection/router.py` |
| `app.connection` | `app.services` | `back-python/app/connection/admin_service.py`, `back-python/app/connection/agent_admin_mcp.py`, `back-python/app/connection/agent_admin_service.py`, `back-python/app/connection/calendar_oauth.py`, `back-python/app/connection/connection_service.py`, `back-python/app/connection/function_permissions.py`, `back-python/app/connection/mcp.py`, `back-python/app/connection/oauth_runtime.py`, `back-python/app/connection/oauth_service.py`, `back-python/app/connection/router.py`, `back-python/app/connection/service_selection.py` |
| `app.connection` | `core.authorize` | `back-python/app/connection/assertions.py`, `back-python/app/connection/facade.py`, `back-python/app/connection/router.py` |
| `app.connection` | `core.database` | `back-python/app/connection/admin_service.py`, `back-python/app/connection/agent_admin_service.py`, `back-python/app/connection/connection_service.py`, `back-python/app/connection/function_permissions.py`, `back-python/app/connection/models.py`, `back-python/app/connection/oauth_runtime.py`, `back-python/app/connection/oauth_service.py`, `back-python/app/connection/router.py`, `back-python/app/connection/service_selection.py` |
| `app.connection` | `core.dbadmin` | `back-python/app/connection/dbadmin.py` |
| `app.connection` | `core.i18n` | `back-python/app/connection/connection_service.py`, `back-python/app/connection/oauth_runtime.py`, `back-python/app/connection/router.py` |
| `app.connection` | `core.settings` | `back-python/app/connection/oauth_service.py` |
| `app.connection` | `core.user` | `back-python/app/connection/router.py` |
| `app.connection` | `core.util` | `back-python/app/connection/connection_service.py`, `back-python/app/connection/oauth_service.py` |
| `app.console` | `app.agent` | `back-python/app/console/__init__.py`, `back-python/app/console/connection_service.py`, `back-python/app/console/editor_service.py`, `back-python/app/console/provisioning.py`, `back-python/app/console/router.py` |
| `app.console` | `app.connection` | `back-python/app/console/connection_service.py`, `back-python/app/console/editor_service.py`, `back-python/app/console/exec_credentials.py`, `back-python/app/console/helper_service.py`, `back-python/app/console/provisioning.py`, `back-python/app/console/router.py` |
| `app.console` | `app.file_share` | `back-python/app/console/file_transport.py` |
| `app.console` | `app.services` | `back-python/app/console/__init__.py`, `back-python/app/console/connection_service.py`, `back-python/app/console/editor_service.py`, `back-python/app/console/file_transport.py`, `back-python/app/console/mcp.py`, `back-python/app/console/provisioning.py`, `back-python/app/console/router.py`, `back-python/app/console/ssh_client.py` |
| `app.console` | `core.authorize` | `back-python/app/console/router.py` |
| `app.console` | `core.database` | `back-python/app/console/connection_service.py`, `back-python/app/console/editor_service.py`, `back-python/app/console/exec_credentials.py`, `back-python/app/console/helper_service.py`, `back-python/app/console/models.py`, `back-python/app/console/router.py` |
| `app.console` | `core.i18n` | `back-python/app/console/connection_service.py`, `back-python/app/console/router.py` |
| `app.console` | `core.settings` | `back-python/app/console/router.py` |
| `app.console` | `core.util` | `back-python/app/console/exec_credentials.py`, `back-python/app/console/file_transport.py` |
| `app.contact` | `app.agent` | `back-python/app/contact/discovery.py`, `back-python/app/contact/mcp.py`, `back-python/app/contact/router.py` |
| `app.contact` | `app.conversation` | `back-python/app/contact/service.py` |
| `app.contact` | `app.llm` | `back-python/app/contact/discovery.py`, `back-python/app/contact/discovery_inference.py` |
| `app.contact` | `app.memory` | `back-python/app/contact/countries.py`, `back-python/app/contact/directory.py`, `back-python/app/contact/discovery.py`, `back-python/app/contact/discovery_inference.py`, `back-python/app/contact/facade.py`, `back-python/app/contact/mcp.py`, `back-python/app/contact/reconciliation.py`, `back-python/app/contact/resources.py`, `back-python/app/contact/router.py`, `back-python/app/contact/schemas.py`, `back-python/app/contact/service.py` |
| `app.contact` | `app.messenger` | `back-python/app/contact/service.py` |
| `app.contact` | `app.services` | `back-python/app/contact/mcp.py` |
| `app.contact` | `app.work` | `back-python/app/contact/service.py` |
| `app.contact` | `core.authorize` | `back-python/app/contact/router.py` |
| `app.contact` | `core.database` | `back-python/app/contact/directory.py`, `back-python/app/contact/discovery.py`, `back-python/app/contact/discovery_inference.py`, `back-python/app/contact/models.py`, `back-python/app/contact/reconciliation.py`, `back-python/app/contact/service.py` |
| `app.contact` | `core.params` | `back-python/app/contact/countries.py`, `back-python/app/contact/discovery.py`, `back-python/app/contact/reconciliation.py` |
| `app.contact` | `core.util` | `back-python/app/contact/countries.py`, `back-python/app/contact/directory.py`, `back-python/app/contact/discovery.py`, `back-python/app/contact/discovery_inference.py` |
| `app.conversation` | `app.agent` | `back-python/app/conversation/artifact_delivery.py`, `back-python/app/conversation/checkpoint_journal.py`, `back-python/app/conversation/contact_authorization.py`, `back-python/app/conversation/context.py`, `back-python/app/conversation/contracts.py`, `back-python/app/conversation/deep.py`, `back-python/app/conversation/deep_failures.py`, `back-python/app/conversation/directives.py`, `back-python/app/conversation/facade.py`, `back-python/app/conversation/inspection_service.py`, `back-python/app/conversation/mcp.py`, `back-python/app/conversation/monitoring_service.py`, `back-python/app/conversation/process_admission.py`, `back-python/app/conversation/process_inputs.py`, `back-python/app/conversation/router.py`, `back-python/app/conversation/runtime.py`, `back-python/app/conversation/scheduler.py`, `back-python/app/conversation/service.py`, `back-python/app/conversation/work_objective.py` |
| `app.conversation` | `app.code` | `back-python/app/conversation/repository_display.py`, `back-python/app/conversation/service.py` |
| `app.conversation` | `app.connection` | `back-python/app/conversation/contact_authorization.py`, `back-python/app/conversation/context.py`, `back-python/app/conversation/facade.py`, `back-python/app/conversation/inspection_service.py`, `back-python/app/conversation/monitoring_service.py`, `back-python/app/conversation/process_admission.py`, `back-python/app/conversation/process_inputs.py`, `back-python/app/conversation/process_interactions.py`, `back-python/app/conversation/resource_facade.py`, `back-python/app/conversation/scheduler.py`, `back-python/app/conversation/service.py`, `back-python/app/conversation/work_link_projection.py` |
| `app.conversation` | `app.file_share` | `back-python/app/conversation/artifact_delivery.py`, `back-python/app/conversation/context.py`, `back-python/app/conversation/mcp.py`, `back-python/app/conversation/process_interactions.py`, `back-python/app/conversation/process_outputs.py`, `back-python/app/conversation/service.py` |
| `app.conversation` | `app.llm` | `back-python/app/conversation/facade.py`, `back-python/app/conversation/inspection_service.py`, `back-python/app/conversation/management_service.py`, `back-python/app/conversation/monitoring_service.py`, `back-python/app/conversation/process_admission.py`, `back-python/app/conversation/process_inputs.py`, `back-python/app/conversation/schemas.py`, `back-python/app/conversation/service.py`, `back-python/app/conversation/work_objective.py` |
| `app.conversation` | `app.messenger` | `back-python/app/conversation/activity_facade.py`, `back-python/app/conversation/contact_authorization.py`, `back-python/app/conversation/context.py`, `back-python/app/conversation/deep.py`, `back-python/app/conversation/document_display.py`, `back-python/app/conversation/facade.py`, `back-python/app/conversation/inspection_service.py`, `back-python/app/conversation/mcp.py`, `back-python/app/conversation/monitoring_service.py`, `back-python/app/conversation/process_admission.py`, `back-python/app/conversation/process_editor_context.py`, `back-python/app/conversation/process_inputs.py`, `back-python/app/conversation/process_interactions.py`, `back-python/app/conversation/process_outputs.py`, `back-python/app/conversation/repository_display.py`, `back-python/app/conversation/resource_facade.py`, `back-python/app/conversation/scheduler.py`, `back-python/app/conversation/service.py`, `back-python/app/conversation/work_link_projection.py`, `back-python/app/conversation/work_projection.py` |
| `app.conversation` | `app.process` | `back-python/app/conversation/contracts.py`, `back-python/app/conversation/facade.py`, `back-python/app/conversation/mcp.py`, `back-python/app/conversation/process_admission.py`, `back-python/app/conversation/process_inputs.py`, `back-python/app/conversation/process_interactions.py`, `back-python/app/conversation/progress.py`, `back-python/app/conversation/scheduler.py`, `back-python/app/conversation/service.py`, `back-python/app/conversation/work_projection.py` |
| `app.conversation` | `app.services` | `back-python/app/conversation/checkpoint_journal.py`, `back-python/app/conversation/contracts.py`, `back-python/app/conversation/deep.py`, `back-python/app/conversation/facade.py`, `back-python/app/conversation/mcp.py`, `back-python/app/conversation/process_admission.py`, `back-python/app/conversation/process_inputs.py`, `back-python/app/conversation/process_interactions.py`, `back-python/app/conversation/repository_display.py`, `back-python/app/conversation/resource_facade.py`, `back-python/app/conversation/service.py` |
| `app.conversation` | `app.work` | `back-python/app/conversation/contracts.py`, `back-python/app/conversation/facade.py`, `back-python/app/conversation/inspection_service.py`, `back-python/app/conversation/mcp.py`, `back-python/app/conversation/monitoring_service.py`, `back-python/app/conversation/progress.py`, `back-python/app/conversation/repository_display.py`, `back-python/app/conversation/scheduler.py`, `back-python/app/conversation/schemas.py`, `back-python/app/conversation/service.py`, `back-python/app/conversation/work_link_projection.py`, `back-python/app/conversation/work_projection.py` |
| `app.conversation` | `core.authorize` | `back-python/app/conversation/router.py` |
| `app.conversation` | `core.database` | `back-python/app/conversation/activity_facade.py`, `back-python/app/conversation/checkpoint_journal.py`, `back-python/app/conversation/contact_authorization.py`, `back-python/app/conversation/context.py`, `back-python/app/conversation/deep.py`, `back-python/app/conversation/deep_failures.py`, `back-python/app/conversation/facade.py`, `back-python/app/conversation/inspection_service.py`, `back-python/app/conversation/management_service.py`, `back-python/app/conversation/mcp.py`, `back-python/app/conversation/models.py`, `back-python/app/conversation/monitoring_service.py`, `back-python/app/conversation/preparation.py`, `back-python/app/conversation/process_admission.py`, `back-python/app/conversation/process_inputs.py`, `back-python/app/conversation/process_interactions.py`, `back-python/app/conversation/process_outputs.py`, `back-python/app/conversation/progress.py`, `back-python/app/conversation/repository_display.py`, `back-python/app/conversation/resource_facade.py`, `back-python/app/conversation/scheduler.py`, `back-python/app/conversation/service.py`, `back-python/app/conversation/work_link_projection.py`, `back-python/app/conversation/work_projection.py` |
| `app.conversation` | `core.failure_journal` | `back-python/app/conversation/deep_failures.py`, `back-python/app/conversation/scheduler.py` |
| `app.conversation` | `core.i18n` | `back-python/app/conversation/contact_authorization.py`, `back-python/app/conversation/deep.py`, `back-python/app/conversation/process_inputs.py`, `back-python/app/conversation/process_interactions.py`, `back-python/app/conversation/process_outputs.py`, `back-python/app/conversation/router.py`, `back-python/app/conversation/service.py`, `back-python/app/conversation/work_objective.py` |
| `app.conversation` | `core.params` | `back-python/app/conversation/deep.py`, `back-python/app/conversation/service.py`, `back-python/app/conversation/work_objective.py` |
| `app.conversation` | `core.settings` | `back-python/app/conversation/mcp.py` |
| `app.conversation` | `core.user` | `back-python/app/conversation/process_inputs.py`, `back-python/app/conversation/process_interactions.py` |
| `app.conversation` | `core.util` | `back-python/app/conversation/checkpoint_journal.py`, `back-python/app/conversation/deep.py`, `back-python/app/conversation/mcp.py`, `back-python/app/conversation/service.py`, `back-python/app/conversation/work_objective.py` |
| `app.dashboard` | `app.agent` | `back-python/app/dashboard/dashboard_service.py`, `back-python/app/dashboard/router.py` |
| `app.dashboard` | `app.llm` | `back-python/app/dashboard/dashboard_service.py` |
| `app.dashboard` | `app.work` | `back-python/app/dashboard/dashboard_service.py` |
| `app.dashboard` | `core.authorize` | `back-python/app/dashboard/router.py` |
| `app.dashboard` | `core.database` | `back-python/app/dashboard/dashboard_service.py` |
| `app.dashboard` | `core.util` | `back-python/app/dashboard/dashboard_service.py` |
| `app.dataset` | `app.document` | `back-python/app/dataset/__init__.py`, `back-python/app/dataset/access.py`, `back-python/app/dataset/apps.py`, `back-python/app/dataset/attachments.py`, `back-python/app/dataset/bootstrap.py`, `back-python/app/dataset/compatibility.py`, `back-python/app/dataset/contracts.py`, `back-python/app/dataset/dbadmin.py`, `back-python/app/dataset/facade.py`, `back-python/app/dataset/library.py`, `back-python/app/dataset/mcp.py`, `back-python/app/dataset/migration.py`, `back-python/app/dataset/models.py`, `back-python/app/dataset/organization.py`, `back-python/app/dataset/ownership.py`, `back-python/app/dataset/passages.py`, `back-python/app/dataset/privileges.py`, `back-python/app/dataset/projection.py`, `back-python/app/dataset/provider.py`, `back-python/app/dataset/query.py`, `back-python/app/dataset/resource_summaries.py`, `back-python/app/dataset/router.py`, `back-python/app/dataset/search.py`, `back-python/app/dataset/search_index.py`, `back-python/app/dataset/search_predicates.py`, `back-python/app/dataset/service.py`, `back-python/app/dataset/sharing.py`, `back-python/app/dataset/topic_assignment.py`, `back-python/app/dataset/usage.py`, `back-python/app/dataset/values.py` |
| `app.document` | `app.agent` | `back-python/app/document/access.py`, `back-python/app/document/agent_library.py`, `back-python/app/document/assertions.py`, `back-python/app/document/bootstrap.py`, `back-python/app/document/bulk_moves.py`, `back-python/app/document/data/access.py`, `back-python/app/document/data/apps.py`, `back-python/app/document/data/attachments.py`, `back-python/app/document/data/compatibility.py`, `back-python/app/document/data/contracts.py`, `back-python/app/document/data/ownership.py`, `back-python/app/document/data/router.py`, `back-python/app/document/data/service.py`, `back-python/app/document/data/topic_assignment.py`, `back-python/app/document/data/usage.py`, `back-python/app/document/dataset_attachments.py`, `back-python/app/document/dataset_port.py`, `back-python/app/document/dataset_references.py`, `back-python/app/document/dataset_usage.py`, `back-python/app/document/dbadmin.py`, `back-python/app/document/document_app_service.py`, `back-python/app/document/document_icons.py`, `back-python/app/document/document_nesting.py`, `back-python/app/document/document_order.py`, `back-python/app/document/document_policy.py`, `back-python/app/document/document_service.py`, `back-python/app/document/document_sharing.py`, `back-python/app/document/document_tags.py`, `back-python/app/document/events.py`, `back-python/app/document/file_import.py`, `back-python/app/document/folder_resources.py`, `back-python/app/document/folder_sharing.py`, `back-python/app/document/internal_attachments.py`, `back-python/app/document/item_sharing.py`, `back-python/app/document/keyword_actions.py`, `back-python/app/document/library_queries.py`, `back-python/app/document/mcp.py`, `back-python/app/document/process_references.py`, `back-python/app/document/resource_service.py`, `back-python/app/document/router.py`, `back-python/app/document/sharing_inheritance.py`, `back-python/app/document/topic_assignment.py`, `back-python/app/document/topic_library.py`, `back-python/app/document/workflow_documents.py` |
| `app.document` | `app.conversation` | `back-python/app/document/bootstrap.py`, `back-python/app/document/conversation_document_adapter.py`, `back-python/app/document/resource_service.py` |
| `app.document` | `app.file_share` | `back-python/app/document/data/apps.py`, `back-python/app/document/data/attachments.py`, `back-python/app/document/data/bootstrap.py`, `back-python/app/document/data/provider.py`, `back-python/app/document/data/search.py`, `back-python/app/document/data/values.py` |
| `app.document` | `app.goal` | `back-python/app/document/bootstrap.py`, `back-python/app/document/goal_document_adapter.py` |
| `app.document` | `app.llm` | `back-python/app/document/data/search.py`, `back-python/app/document/data/search_index.py`, `back-python/app/document/summary_service.py` |
| `app.document` | `app.memory` | `back-python/app/document/data/provider.py`, `back-python/app/document/data/router.py`, `back-python/app/document/data/service.py` |
| `app.document` | `app.process` | `back-python/app/document/internal_attachments.py`, `back-python/app/document/process_references.py` |
| `app.document` | `app.services` | `back-python/app/document/data/mcp.py`, `back-python/app/document/item_sharing.py`, `back-python/app/document/mcp.py`, `back-python/app/document/tool_access.py` |
| `app.document` | `app.share` | `back-python/app/document/access.py`, `back-python/app/document/data/access.py`, `back-python/app/document/data/compatibility.py`, `back-python/app/document/data/dbadmin.py`, `back-python/app/document/data/library.py`, `back-python/app/document/data/models.py`, `back-python/app/document/data/ownership.py`, `back-python/app/document/data/router.py`, `back-python/app/document/data/service.py`, `back-python/app/document/data/sharing.py`, `back-python/app/document/dataset_migration.py`, `back-python/app/document/dataset_port.py`, `back-python/app/document/folder_resources.py`, `back-python/app/document/folder_sharing.py`, `back-python/app/document/goal_document_adapter.py`, `back-python/app/document/item_sharing.py`, `back-python/app/document/library_queries.py`, `back-python/app/document/models.py`, `back-python/app/document/process_migration.py`, `back-python/app/document/resource_service.py`, `back-python/app/document/schemas.py`, `back-python/app/document/sharing_inheritance.py` |
| `app.document` | `app.work` | `back-python/app/document/data/provider.py`, `back-python/app/document/data/service.py`, `back-python/app/document/document_service.py`, `back-python/app/document/file_facade.py`, `back-python/app/document/mcp.py`, `back-python/app/document/resource_service.py` |
| `app.document` | `core.authorize` | `back-python/app/document/access.py`, `back-python/app/document/assertions.py`, `back-python/app/document/bulk_moves.py`, `back-python/app/document/data/access.py`, `back-python/app/document/data/bootstrap.py`, `back-python/app/document/data/router.py`, `back-python/app/document/dataset_usage.py`, `back-python/app/document/document_policy.py`, `back-python/app/document/item_sharing.py`, `back-python/app/document/router.py` |
| `app.document` | `core.database` | `back-python/app/document/access.py`, `back-python/app/document/agent_library.py`, `back-python/app/document/automation.py`, `back-python/app/document/bulk_moves.py`, `back-python/app/document/content.py`, `back-python/app/document/conversation_document_adapter.py`, `back-python/app/document/creation_keys.py`, `back-python/app/document/data/access.py`, `back-python/app/document/data/apps.py`, `back-python/app/document/data/attachments.py`, `back-python/app/document/data/bootstrap.py`, `back-python/app/document/data/compatibility.py`, `back-python/app/document/data/library.py`, `back-python/app/document/data/migration.py`, `back-python/app/document/data/models.py`, `back-python/app/document/data/organization.py`, `back-python/app/document/data/ownership.py`, `back-python/app/document/data/projection.py`, `back-python/app/document/data/provider.py`, `back-python/app/document/data/resource_summaries.py`, `back-python/app/document/data/router.py`, `back-python/app/document/data/search.py`, `back-python/app/document/data/search_index.py`, `back-python/app/document/data/service.py`, `back-python/app/document/data/sharing.py`, `back-python/app/document/data/topic_assignment.py`, `back-python/app/document/data/usage.py`, `back-python/app/document/dataset_attachments.py`, `back-python/app/document/dataset_migration.py`, `back-python/app/document/dataset_port.py`, `back-python/app/document/dataset_references.py`, `back-python/app/document/dataset_usage.py`, `back-python/app/document/document_app_security.py`, `back-python/app/document/document_app_service.py`, `back-python/app/document/document_attachment_service.py`, `back-python/app/document/document_icons.py`, `back-python/app/document/document_library_filters.py`, `back-python/app/document/document_nesting.py`, `back-python/app/document/document_order.py`, `back-python/app/document/document_service.py`, `back-python/app/document/document_structure.py`, `back-python/app/document/document_tags.py`, `back-python/app/document/document_thumbnail_service.py`, `back-python/app/document/effective_sharing.py`, `back-python/app/document/events.py`, `back-python/app/document/file_facade.py`, `back-python/app/document/folder_resources.py`, `back-python/app/document/folder_sharing.py`, `back-python/app/document/folder_tree.py`, `back-python/app/document/goal_document_adapter.py`, `back-python/app/document/inline_content.py`, `back-python/app/document/interface.py`, `back-python/app/document/item_sharing.py`, `back-python/app/document/keyword_actions.py`, `back-python/app/document/library_queries.py`, `back-python/app/document/lifecycle.py`, `back-python/app/document/models.py`, `back-python/app/document/process_migration.py`, `back-python/app/document/query_policy.py`, `back-python/app/document/resource_service.py`, `back-python/app/document/resource_summaries.py`, `back-python/app/document/revision_batching.py`, `back-python/app/document/revision_queries.py`, `back-python/app/document/router.py`, `back-python/app/document/sharing_inheritance.py`, `back-python/app/document/tool_access.py`, `back-python/app/document/topic_assignment.py`, `back-python/app/document/topic_library.py`, `back-python/app/document/workflow_documents.py` |
| `app.document` | `core.dbadmin` | `back-python/app/document/data/dbadmin.py`, `back-python/app/document/dbadmin.py`, `back-python/app/document/document_backup.py`, `back-python/app/document/format_migration.py`, `back-python/app/document/independence.py`, `back-python/app/document/privilege_migration.py`, `back-python/app/document/summary_retirement.py`, `back-python/app/document/tool_migration.py`, `back-python/app/document/unification.py` |
| `app.document` | `core.document` | `back-python/app/document/converted_import.py`, `back-python/app/document/document_thumbnail_service.py` |
| `app.document` | `core.i18n` | `back-python/app/document/resource_service.py` |
| `app.document` | `core.params` | `back-python/app/document/archive_import.py`, `back-python/app/document/content_limits.py`, `back-python/app/document/data/attachments.py`, `back-python/app/document/data/resource_summaries.py`, `back-python/app/document/document_attachment_service.py`, `back-python/app/document/document_thumbnail_service.py`, `back-python/app/document/resource_summaries.py`, `back-python/app/document/router.py` |
| `app.document` | `core.preview` | `back-python/app/document/document_export.py`, `back-python/app/document/document_image_import.py`, `back-python/app/document/document_links.py`, `back-python/app/document/document_thumbnail_service.py`, `back-python/app/document/router.py` |
| `app.document` | `core.settings` | `back-python/app/document/document_thumbnail_cache.py` |
| `app.document` | `core.storage` | `back-python/app/document/automation.py`, `back-python/app/document/content.py`, `back-python/app/document/converted_import.py`, `back-python/app/document/data/attachments.py`, `back-python/app/document/data/compatibility.py`, `back-python/app/document/data/migration.py`, `back-python/app/document/data/provider.py`, `back-python/app/document/data/router.py`, `back-python/app/document/dataset_migration.py`, `back-python/app/document/document_attachment_service.py`, `back-python/app/document/document_cloning.py`, `back-python/app/document/goal_document_adapter.py`, `back-python/app/document/inline_content.py`, `back-python/app/document/process_migration.py`, `back-python/app/document/resource_service.py`, `back-python/app/document/resource_summaries.py`, `back-python/app/document/router.py`, `back-python/app/document/summary_service.py` |
| `app.document` | `core.team` | `back-python/app/document/access.py`, `back-python/app/document/bootstrap.py`, `back-python/app/document/data/service.py`, `back-python/app/document/effective_sharing.py`, `back-python/app/document/sharing_inheritance.py` |
| `app.document` | `core.user` | `back-python/app/document/access.py`, `back-python/app/document/bootstrap.py`, `back-python/app/document/bulk_moves.py`, `back-python/app/document/data/access.py`, `back-python/app/document/data/bootstrap.py`, `back-python/app/document/data/compatibility.py`, `back-python/app/document/data/contracts.py`, `back-python/app/document/data/service.py`, `back-python/app/document/dataset_attachments.py`, `back-python/app/document/dataset_port.py`, `back-python/app/document/dataset_references.py`, `back-python/app/document/dataset_usage.py`, `back-python/app/document/document_attachment_service.py`, `back-python/app/document/document_cloning.py`, `back-python/app/document/document_export.py`, `back-python/app/document/document_image_import.py`, `back-python/app/document/document_links.py`, `back-python/app/document/document_policy.py`, `back-python/app/document/document_service.py`, `back-python/app/document/document_sharing.py`, `back-python/app/document/document_thumbnail_service.py`, `back-python/app/document/events.py`, `back-python/app/document/file_import.py`, `back-python/app/document/folder_resources.py`, `back-python/app/document/folder_tree.py`, `back-python/app/document/format_facade.py`, `back-python/app/document/interface.py`, `back-python/app/document/internal_attachments.py`, `back-python/app/document/item_sharing.py`, `back-python/app/document/library_queries.py`, `back-python/app/document/process_references.py`, `back-python/app/document/resource_service.py`, `back-python/app/document/resource_summaries.py`, `back-python/app/document/router.py`, `back-python/app/document/sharing_inheritance.py`, `back-python/app/document/summary_service.py`, `back-python/app/document/workflow_documents.py` |
| `app.document` | `core.util` | `back-python/app/document/agent_html_layout.py`, `back-python/app/document/converted_import.py`, `back-python/app/document/data/attachments.py`, `back-python/app/document/data/provider.py`, `back-python/app/document/data/resource_summaries.py`, `back-python/app/document/data/service.py`, `back-python/app/document/document_attachment_service.py`, `back-python/app/document/document_links.py`, `back-python/app/document/document_service.py`, `back-python/app/document/document_thumbnail_service.py`, `back-python/app/document/file_facade.py`, `back-python/app/document/file_import.py`, `back-python/app/document/formats.py`, `back-python/app/document/inline_content.py`, `back-python/app/document/mindmap/__init__.py`, `back-python/app/document/models.py`, `back-python/app/document/resource_service.py`, `back-python/app/document/resource_summaries.py`, `back-python/app/document/router.py`, `back-python/app/document/schemas.py`, `back-python/app/document/text/__init__.py` |
| `app.documentation` | `core.database` | `back-python/app/documentation/__main__.py`, `back-python/app/documentation/models.py`, `back-python/app/documentation/search.py` |
| `app.dream` | `app.agent` | `back-python/app/dream/events.py`, `back-python/app/dream/manual.py`, `back-python/app/dream/monitoring_service.py`, `back-python/app/dream/router.py`, `back-python/app/dream/scheduler.py` |
| `app.dream` | `app.connection` | `back-python/app/dream/dbadmin.py`, `back-python/app/dream/evidence_access.py`, `back-python/app/dream/mechanisms/conversation_memory.py`, `back-python/app/dream/mechanisms/sequential_topic_classification.py`, `back-python/app/dream/mechanisms/topic_classification.py`, `back-python/app/dream/monitoring_service.py` |
| `app.dream` | `app.contact` | `back-python/app/dream/mechanisms/contact_reconciliation.py` |
| `app.dream` | `app.conversation` | `back-python/app/dream/mechanisms/conversation_memory.py`, `back-python/app/dream/mechanisms/sequential_topic_classification.py`, `back-python/app/dream/mechanisms/topic_classification.py`, `back-python/app/dream/monitoring_service.py` |
| `app.dream` | `app.dataset` | `back-python/app/dream/mechanisms/dataset_index.py`, `back-python/app/dream/mechanisms/resource_summaries.py`, `back-python/app/dream/mechanisms/resource_topic_classification.py`, `back-python/app/dream/monitoring_service.py` |
| `app.dream` | `app.document` | `back-python/app/dream/manual.py`, `back-python/app/dream/mechanisms/document_structure.py`, `back-python/app/dream/mechanisms/file_thumbnails.py`, `back-python/app/dream/mechanisms/memory_extraction.py`, `back-python/app/dream/mechanisms/resource_summaries.py`, `back-python/app/dream/mechanisms/resource_topic_classification.py`, `back-python/app/dream/mechanisms/work_outcome_reflection.py`, `back-python/app/dream/monitoring_service.py`, `back-python/app/dream/outcome_evidence.py`, `back-python/app/dream/router.py` |
| `app.dream` | `app.goal` | `back-python/app/dream/outcome_evidence.py` |
| `app.dream` | `app.llm` | `back-python/app/dream/attachment_processing.py`, `back-python/app/dream/evaluation.py`, `back-python/app/dream/evidence_access.py`, `back-python/app/dream/live_topics.py`, `back-python/app/dream/manual.py`, `back-python/app/dream/mechanisms/attachment_memory.py`, `back-python/app/dream/mechanisms/contact_reconciliation.py`, `back-python/app/dream/mechanisms/conversation_memory.py`, `back-python/app/dream/mechanisms/dataset_index.py`, `back-python/app/dream/mechanisms/memory_decisions.py`, `back-python/app/dream/mechanisms/memory_extraction.py`, `back-python/app/dream/mechanisms/resource_summaries.py`, `back-python/app/dream/mechanisms/resource_topic_classification.py`, `back-python/app/dream/mechanisms/sequential_topic_classification.py`, `back-python/app/dream/mechanisms/topic_classification.py`, `back-python/app/dream/mechanisms/work_memory.py`, `back-python/app/dream/mechanisms/work_outcome_reflection.py`, `back-python/app/dream/monitoring_service.py`, `back-python/app/dream/scheduler.py`, `back-python/app/dream/schemas.py` |
| `app.dream` | `app.memory` | `back-python/app/dream/__init__.py`, `back-python/app/dream/contracts.py`, `back-python/app/dream/manual.py`, `back-python/app/dream/mechanisms/attachment_memory.py`, `back-python/app/dream/mechanisms/conversation_memory.py`, `back-python/app/dream/mechanisms/document_structure.py`, `back-python/app/dream/mechanisms/file_thumbnails.py`, `back-python/app/dream/mechanisms/memory_extraction.py`, `back-python/app/dream/mechanisms/memory_maintenance.py`, `back-python/app/dream/mechanisms/process_memory.py`, `back-python/app/dream/mechanisms/stale_memory.py`, `back-python/app/dream/mechanisms/work_memory.py`, `back-python/app/dream/mechanisms/work_outcome_reflection.py`, `back-python/app/dream/outcome_evidence.py`, `back-python/app/dream/router.py`, `back-python/app/dream/scheduler.py` |
| `app.dream` | `app.messenger` | `back-python/app/dream/dbadmin.py`, `back-python/app/dream/evidence_access.py`, `back-python/app/dream/live_topics.py`, `back-python/app/dream/mechanisms/conversation_memory.py`, `back-python/app/dream/mechanisms/sequential_topic_classification.py`, `back-python/app/dream/mechanisms/topic_classification.py`, `back-python/app/dream/monitoring_service.py` |
| `app.dream` | `app.process` | `back-python/app/dream/mechanisms/process_memory.py` |
| `app.dream` | `app.topic` | `back-python/app/dream/dbadmin.py`, `back-python/app/dream/mechanisms/conversation_memory.py`, `back-python/app/dream/mechanisms/resource_topic_classification.py`, `back-python/app/dream/mechanisms/sequential_topic_classification.py`, `back-python/app/dream/mechanisms/topic_classification.py`, `back-python/app/dream/mechanisms/work_memory.py`, `back-python/app/dream/mechanisms/work_outcome_reflection.py` |
| `app.dream` | `app.voice` | `back-python/app/dream/monitoring_service.py`, `back-python/app/dream/scheduler.py` |
| `app.dream` | `app.work` | `back-python/app/dream/dbadmin.py`, `back-python/app/dream/mechanisms/conversation_memory.py`, `back-python/app/dream/mechanisms/sequential_topic_classification.py`, `back-python/app/dream/mechanisms/topic_classification.py`, `back-python/app/dream/mechanisms/work_memory.py`, `back-python/app/dream/mechanisms/work_outcome_reflection.py`, `back-python/app/dream/monitoring_service.py`, `back-python/app/dream/outcome_evidence.py`, `back-python/app/dream/scheduler.py` |
| `app.dream` | `core.authorize` | `back-python/app/dream/events.py`, `back-python/app/dream/router.py` |
| `app.dream` | `core.database` | `back-python/app/dream/attachment_processing.py`, `back-python/app/dream/events.py`, `back-python/app/dream/evidence_access.py`, `back-python/app/dream/live_topics.py`, `back-python/app/dream/manual.py`, `back-python/app/dream/mechanisms/attachment_memory.py`, `back-python/app/dream/mechanisms/contact_reconciliation.py`, `back-python/app/dream/mechanisms/conversation_memory.py`, `back-python/app/dream/mechanisms/dataset_index.py`, `back-python/app/dream/mechanisms/document_structure.py`, `back-python/app/dream/mechanisms/file_catalogue.py`, `back-python/app/dream/mechanisms/file_thumbnails.py`, `back-python/app/dream/mechanisms/memory_maintenance.py`, `back-python/app/dream/mechanisms/process_memory.py`, `back-python/app/dream/mechanisms/resource_index.py`, `back-python/app/dream/mechanisms/resource_summaries.py`, `back-python/app/dream/mechanisms/resource_topic_classification.py`, `back-python/app/dream/mechanisms/sequential_topic_classification.py`, `back-python/app/dream/mechanisms/stale_memory.py`, `back-python/app/dream/mechanisms/topic_classification.py`, `back-python/app/dream/mechanisms/work_memory.py`, `back-python/app/dream/mechanisms/work_outcome_reflection.py`, `back-python/app/dream/models.py`, `back-python/app/dream/monitoring_publisher.py`, `back-python/app/dream/monitoring_service.py`, `back-python/app/dream/scheduler.py`, `back-python/app/dream/service.py` |
| `app.dream` | `core.dbadmin` | `back-python/app/dream/dbadmin.py` |
| `app.dream` | `core.document` | `back-python/app/dream/attachment_processing.py`, `back-python/app/dream/manual.py`, `back-python/app/dream/mechanisms/file_thumbnails.py` |
| `app.dream` | `core.i18n` | `back-python/app/dream/attachment_processing.py`, `back-python/app/dream/language.py`, `back-python/app/dream/mechanisms/sequential_topic_classification.py`, `back-python/app/dream/mechanisms/topic_classification.py`, `back-python/app/dream/mechanisms/work_outcome_reflection.py` |
| `app.dream` | `core.params` | `back-python/app/dream/mechanisms/attachment_memory.py`, `back-python/app/dream/mechanisms/contact_reconciliation.py`, `back-python/app/dream/mechanisms/conversation_memory.py`, `back-python/app/dream/mechanisms/file_catalogue.py`, `back-python/app/dream/mechanisms/memory_extraction.py`, `back-python/app/dream/mechanisms/memory_maintenance.py`, `back-python/app/dream/mechanisms/resource_topic_classification.py`, `back-python/app/dream/mechanisms/stale_memory.py`, `back-python/app/dream/mechanisms/topic_classification.py`, `back-python/app/dream/mechanisms/work_memory.py`, `back-python/app/dream/mechanisms/work_outcome_reflection.py`, `back-python/app/dream/registry.py`, `back-python/app/dream/scheduler.py`, `back-python/app/dream/service.py` |
| `app.dream` | `core.preview` | `back-python/app/dream/manual.py`, `back-python/app/dream/mechanisms/file_thumbnails.py` |
| `app.dream` | `core.user` | `back-python/app/dream/events.py`, `back-python/app/dream/manual.py`, `back-python/app/dream/mechanisms/file_thumbnails.py` |
| `app.dream` | `core.util` | `back-python/app/dream/attachment_processing.py`, `back-python/app/dream/contracts.py`, `back-python/app/dream/mechanisms/resource_topic_classification.py` |
| `app.file_share` | `app.agent` | `back-python/app/file_share/__init__.py`, `back-python/app/file_share/browser.py`, `back-python/app/file_share/browser_policy.py`, `back-python/app/file_share/browser_router.py`, `back-python/app/file_share/document_import.py`, `back-python/app/file_share/galaris_provider.py`, `back-python/app/file_share/mcp.py`, `back-python/app/file_share/messenger_transport.py`, `back-python/app/file_share/planner_adapter.py`, `back-python/app/file_share/resource_contracts.py`, `back-python/app/file_share/router.py` |
| `app.file_share` | `app.connection` | `back-python/app/file_share/catalogue.py`, `back-python/app/file_share/catalogue_resources.py`, `back-python/app/file_share/connection_diagnostics.py`, `back-python/app/file_share/file_share_service.py`, `back-python/app/file_share/indexing.py`, `back-python/app/file_share/resource_observation.py`, `back-python/app/file_share/thumbnail_service.py` |
| `app.file_share` | `app.console` | `back-python/app/file_share/browser.py`, `back-python/app/file_share/catalogue.py`, `back-python/app/file_share/file_share_service.py`, `back-python/app/file_share/resource_service.py` |
| `app.file_share` | `app.conversation` | `back-python/app/file_share/galaris_provider.py` |
| `app.file_share` | `app.document` | `back-python/app/file_share/__init__.py`, `back-python/app/file_share/browser.py`, `back-python/app/file_share/browser_policy.py`, `back-python/app/file_share/browser_router.py`, `back-python/app/file_share/catalogue_resources.py`, `back-python/app/file_share/document_folders.py`, `back-python/app/file_share/document_import.py`, `back-python/app/file_share/managed_files.py`, `back-python/app/file_share/mcp.py`, `back-python/app/file_share/resource_index.py`, `back-python/app/file_share/resource_index_query.py`, `back-python/app/file_share/resource_service.py` |
| `app.file_share` | `app.documentation` | `back-python/app/file_share/documentation_provider.py` |
| `app.file_share` | `app.goal` | `back-python/app/file_share/browser_policy.py`, `back-python/app/file_share/galaris_provider.py` |
| `app.file_share` | `app.image` | `back-python/app/file_share/file_share_service.py` |
| `app.file_share` | `app.memory` | `back-python/app/file_share/__init__.py`, `back-python/app/file_share/browser_router.py`, `back-python/app/file_share/catalogue.py`, `back-python/app/file_share/catalogue_resources.py`, `back-python/app/file_share/enrichment.py`, `back-python/app/file_share/fingerprinting.py`, `back-python/app/file_share/galaris_provider.py`, `back-python/app/file_share/indexing.py`, `back-python/app/file_share/managed_files.py`, `back-python/app/file_share/models.py`, `back-python/app/file_share/operation_memos.py`, `back-python/app/file_share/resource_analysis.py`, `back-python/app/file_share/resource_contracts.py`, `back-python/app/file_share/resource_description.py`, `back-python/app/file_share/resource_index_content.py`, `back-python/app/file_share/resource_index_query.py`, `back-python/app/file_share/resource_observation.py`, `back-python/app/file_share/resource_service.py` |
| `app.file_share` | `app.messenger` | `back-python/app/file_share/browser_policy.py`, `back-python/app/file_share/catalogue.py`, `back-python/app/file_share/file_share_service.py` |
| `app.file_share` | `app.process` | `back-python/app/file_share/galaris_provider.py`, `back-python/app/file_share/process_provider.py` |
| `app.file_share` | `app.services` | `back-python/app/file_share/__init__.py`, `back-python/app/file_share/bridges.py`, `back-python/app/file_share/catalogue.py`, `back-python/app/file_share/catalogue_resources.py`, `back-python/app/file_share/connection_diagnostics.py`, `back-python/app/file_share/documentation_provider.py`, `back-python/app/file_share/file_share_service.py`, `back-python/app/file_share/galaris_provider.py`, `back-python/app/file_share/indexing.py`, `back-python/app/file_share/mcp.py`, `back-python/app/file_share/resource_contracts.py`, `back-python/app/file_share/resource_observation.py`, `back-python/app/file_share/resource_service.py`, `back-python/app/file_share/thumbnail_service.py`, `back-python/app/file_share/transport.py` |
| `app.file_share` | `app.skill` | `back-python/app/file_share/browser.py`, `back-python/app/file_share/galaris_provider.py`, `back-python/app/file_share/mcp.py`, `back-python/app/file_share/skill_provider.py` |
| `app.file_share` | `app.work` | `back-python/app/file_share/galaris_provider.py`, `back-python/app/file_share/messenger_transport.py`, `back-python/app/file_share/resource_index.py`, `back-python/app/file_share/resource_index_query.py` |
| `app.file_share` | `bridge.affine` | `back-python/app/file_share/bridges.py` |
| `app.file_share` | `core.authorize` | `back-python/app/file_share/browser_policy.py`, `back-python/app/file_share/browser_router.py`, `back-python/app/file_share/catalogue.py`, `back-python/app/file_share/document_import.py`, `back-python/app/file_share/facade.py`, `back-python/app/file_share/media_access.py`, `back-python/app/file_share/media_router.py`, `back-python/app/file_share/router.py` |
| `app.file_share` | `core.database` | `back-python/app/file_share/browser_policy.py`, `back-python/app/file_share/browser_router.py`, `back-python/app/file_share/catalogue.py`, `back-python/app/file_share/catalogue_resources.py`, `back-python/app/file_share/document_import.py`, `back-python/app/file_share/document_rag_cache.py`, `back-python/app/file_share/enrichment.py`, `back-python/app/file_share/facade.py`, `back-python/app/file_share/fingerprinting.py`, `back-python/app/file_share/indexing.py`, `back-python/app/file_share/managed_files.py`, `back-python/app/file_share/media_access.py`, `back-python/app/file_share/models.py`, `back-python/app/file_share/operation_memos.py`, `back-python/app/file_share/resource_description.py`, `back-python/app/file_share/resource_index.py`, `back-python/app/file_share/resource_index_query.py`, `back-python/app/file_share/resource_observation.py`, `back-python/app/file_share/resource_service.py`, `back-python/app/file_share/router.py`, `back-python/app/file_share/thumbnail_service.py` |
| `app.file_share` | `core.dbadmin` | `back-python/app/file_share/dbadmin.py` |
| `app.file_share` | `core.document` | `back-python/app/file_share/document_facade.py`, `back-python/app/file_share/document_retrieval.py`, `back-python/app/file_share/document_search.py`, `back-python/app/file_share/mcp.py`, `back-python/app/file_share/resource_index.py`, `back-python/app/file_share/thumbnail_service.py` |
| `app.file_share` | `core.i18n` | `back-python/app/file_share/bridges.py`, `back-python/app/file_share/file_share_service.py`, `back-python/app/file_share/messenger_transport.py` |
| `app.file_share` | `core.params` | `back-python/app/file_share/document_import.py`, `back-python/app/file_share/indexing.py`, `back-python/app/file_share/managed_files.py`, `back-python/app/file_share/resource_delivery.py`, `back-python/app/file_share/resource_index_query.py`, `back-python/app/file_share/resource_service.py` |
| `app.file_share` | `core.preview` | `back-python/app/file_share/__init__.py`, `back-python/app/file_share/browser.py`, `back-python/app/file_share/catalogue_resources.py`, `back-python/app/file_share/managed_files.py`, `back-python/app/file_share/thumbnail_service.py`, `back-python/app/file_share/web_preview.py` |
| `app.file_share` | `core.secrets` | `back-python/app/file_share/media_access.py` |
| `app.file_share` | `core.settings` | `back-python/app/file_share/media_router.py` |
| `app.file_share` | `core.storage` | `back-python/app/file_share/browser.py`, `back-python/app/file_share/browser_router.py`, `back-python/app/file_share/document_facade.py`, `back-python/app/file_share/document_rag_cache.py`, `back-python/app/file_share/managed_files.py`, `back-python/app/file_share/operation_memos.py`, `back-python/app/file_share/resource_index.py`, `back-python/app/file_share/resource_index_query.py`, `back-python/app/file_share/resource_service.py`, `back-python/app/file_share/router.py` |
| `app.file_share` | `core.user` | `back-python/app/file_share/browser_policy.py`, `back-python/app/file_share/browser_router.py`, `back-python/app/file_share/catalogue.py`, `back-python/app/file_share/document_folders.py`, `back-python/app/file_share/document_import.py`, `back-python/app/file_share/facade.py`, `back-python/app/file_share/media_access.py` |
| `app.file_share` | `core.util` | `back-python/app/file_share/browser_router.py`, `back-python/app/file_share/document_facade.py`, `back-python/app/file_share/document_search.py`, `back-python/app/file_share/enrichment.py`, `back-python/app/file_share/fingerprinting.py`, `back-python/app/file_share/indexing.py`, `back-python/app/file_share/managed_files.py`, `back-python/app/file_share/mcp.py`, `back-python/app/file_share/media_router.py`, `back-python/app/file_share/messenger_transport.py`, `back-python/app/file_share/operation_memos.py`, `back-python/app/file_share/process_provider.py`, `back-python/app/file_share/resource_index.py`, `back-python/app/file_share/resource_index_query.py`, `back-python/app/file_share/resource_service.py`, `back-python/app/file_share/resource_uri.py`, `back-python/app/file_share/router.py`, `back-python/app/file_share/transport.py`, `back-python/app/file_share/web_transport.py` |
| `app.goal` | `app.agent` | `back-python/app/goal/__init__.py`, `back-python/app/goal/context.py`, `back-python/app/goal/events.py`, `back-python/app/goal/goal_service.py`, `back-python/app/goal/hierarchy.py`, `back-python/app/goal/models.py`, `back-python/app/goal/retrospective.py`, `back-python/app/goal/router.py`, `back-python/app/goal/runner.py` |
| `app.goal` | `app.connection` | `back-python/app/goal/mcp.py`, `back-python/app/goal/models.py`, `back-python/app/goal/resource_facade.py` |
| `app.goal` | `app.llm` | `back-python/app/goal/evaluation.py`, `back-python/app/goal/goal_service.py`, `back-python/app/goal/models.py`, `back-python/app/goal/runner.py` |
| `app.goal` | `app.messenger` | `back-python/app/goal/goal_service.py`, `back-python/app/goal/referrer_wait.py` |
| `app.goal` | `app.process` | `back-python/app/goal/goal_service.py`, `back-python/app/goal/mcp.py`, `back-python/app/goal/router.py`, `back-python/app/goal/runner.py` |
| `app.goal` | `app.services` | `back-python/app/goal/access.py`, `back-python/app/goal/goal_service.py`, `back-python/app/goal/mcp.py`, `back-python/app/goal/retrospective.py` |
| `app.goal` | `app.work` | `back-python/app/goal/calendar.py`, `back-python/app/goal/goal_service.py`, `back-python/app/goal/models.py`, `back-python/app/goal/referrer_wait.py`, `back-python/app/goal/resource_facade.py`, `back-python/app/goal/retrospective.py`, `back-python/app/goal/runner.py` |
| `app.goal` | `core.authorize` | `back-python/app/goal/router.py` |
| `app.goal` | `core.database` | `back-python/app/goal/calendar.py`, `back-python/app/goal/category_service.py`, `back-python/app/goal/context.py`, `back-python/app/goal/events.py`, `back-python/app/goal/facade.py`, `back-python/app/goal/goal_service.py`, `back-python/app/goal/models.py`, `back-python/app/goal/referrer_wait.py`, `back-python/app/goal/resource_facade.py`, `back-python/app/goal/retrospective.py`, `back-python/app/goal/router.py`, `back-python/app/goal/runner.py`, `back-python/app/goal/settings_service.py` |
| `app.goal` | `core.dbadmin` | `back-python/app/goal/agenda_upgrade.py`, `back-python/app/goal/dbadmin.py` |
| `app.goal` | `core.i18n` | `back-python/app/goal/goal_service.py`, `back-python/app/goal/referrer_wait.py`, `back-python/app/goal/retrospective.py`, `back-python/app/goal/router.py`, `back-python/app/goal/runner.py` |
| `app.goal` | `core.params` | `back-python/app/goal/facade.py`, `back-python/app/goal/settings_service.py` |
| `app.goal` | `core.scheduling` | `back-python/app/goal/__init__.py` |
| `app.goal` | `core.storage` | `back-python/app/goal/dbadmin.py` |
| `app.goal` | `core.user` | `back-python/app/goal/category_service.py`, `back-python/app/goal/events.py`, `back-python/app/goal/goal_service.py`, `back-python/app/goal/hierarchy.py`, `back-python/app/goal/router.py` |
| `app.goal` | `core.util` | `back-python/app/goal/router.py`, `back-python/app/goal/schemas.py` |
| `app.harness` | `app.agent` | `back-python/app/harness/checkpoint.py`, `back-python/app/harness/checkpoint_policy.py`, `back-python/app/harness/claude_checkpoint.py`, `back-python/app/harness/claude_diagnostics.py`, `back-python/app/harness/claude_driver.py`, `back-python/app/harness/claude_mcp.py`, `back-python/app/harness/claude_media.py`, `back-python/app/harness/claude_runtime.py`, `back-python/app/harness/claude_tool_discovery.py`, `back-python/app/harness/conversation.py`, `back-python/app/harness/conversation_protocol.py`, `back-python/app/harness/driver.py`, `back-python/app/harness/executor.py`, `back-python/app/harness/mcp_toolset.py`, `back-python/app/harness/media.py`, `back-python/app/harness/prompt.py`, `back-python/app/harness/run_control.py`, `back-python/app/harness/runtime.py`, `back-python/app/harness/work_tool_scope.py` |
| `app.harness` | `app.console` | `back-python/app/harness/claude_driver.py`, `back-python/app/harness/claude_memory.py`, `back-python/app/harness/executor.py`, `back-python/app/harness/work_tool_scope.py` |
| `app.harness` | `app.conversation` | `back-python/app/harness/conversation.py` |
| `app.harness` | `app.file_share` | `back-python/app/harness/claude_driver.py`, `back-python/app/harness/claude_media.py`, `back-python/app/harness/claude_memory.py`, `back-python/app/harness/executor.py`, `back-python/app/harness/media.py`, `back-python/app/harness/runtime.py`, `back-python/app/harness/work_tool_scope.py` |
| `app.harness` | `app.llm` | `back-python/app/harness/claude_driver.py`, `back-python/app/harness/claude_media.py`, `back-python/app/harness/conversation.py`, `back-python/app/harness/executor.py`, `back-python/app/harness/mcp_toolset.py`, `back-python/app/harness/media.py`, `back-python/app/harness/runtime.py` |
| `app.harness` | `app.messenger` | `back-python/app/harness/conversation.py`, `back-python/app/harness/executor.py` |
| `app.harness` | `app.process` | `back-python/app/harness/conversation.py`, `back-python/app/harness/executor.py` |
| `app.harness` | `app.services` | `back-python/app/harness/checkpoint.py`, `back-python/app/harness/claude_checkpoint.py`, `back-python/app/harness/claude_driver.py`, `back-python/app/harness/claude_mcp.py`, `back-python/app/harness/claude_tool_discovery.py`, `back-python/app/harness/conversation.py`, `back-python/app/harness/executor.py`, `back-python/app/harness/mcp_toolset.py`, `back-python/app/harness/runtime.py`, `back-python/app/harness/work_tool_scope.py` |
| `app.harness` | `app.skill` | `back-python/app/harness/claude_skills.py`, `back-python/app/harness/skills.py` |
| `app.harness` | `core.database` | `back-python/app/harness/claude_driver.py`, `back-python/app/harness/claude_memory.py`, `back-python/app/harness/claude_skills.py`, `back-python/app/harness/claude_tool_discovery.py`, `back-python/app/harness/conversation.py`, `back-python/app/harness/executor.py`, `back-python/app/harness/mcp_toolset.py`, `back-python/app/harness/runtime.py`, `back-python/app/harness/work_tool_scope.py` |
| `app.harness` | `core.document` | `back-python/app/harness/media.py` |
| `app.harness` | `core.failure_journal` | `back-python/app/harness/runtime.py` |
| `app.harness` | `core.i18n` | `back-python/app/harness/claude_runtime.py`, `back-python/app/harness/conversation.py`, `back-python/app/harness/executor.py`, `back-python/app/harness/media.py`, `back-python/app/harness/runtime.py` |
| `app.harness` | `core.params` | `back-python/app/harness/claude_driver.py`, `back-python/app/harness/conversation.py`, `back-python/app/harness/executor.py`, `back-python/app/harness/media.py`, `back-python/app/harness/runtime.py` |
| `app.harness` | `core.util` | `back-python/app/harness/claude_checkpoint.py`, `back-python/app/harness/claude_mcp.py`, `back-python/app/harness/claude_memory.py`, `back-python/app/harness/claude_runtime.py`, `back-python/app/harness/media.py`, `back-python/app/harness/tool_results.py` |
| `app.harnesses` | `app.agent` | `back-python/app/harnesses/agent_adapter.py`, `back-python/app/harnesses/agent_driver.py`, `back-python/app/harnesses/checkpoint_policy.py`, `back-python/app/harnesses/configuration.py`, `back-python/app/harnesses/contracts.py`, `back-python/app/harnesses/driver.py`, `back-python/app/harnesses/facade.py`, `back-python/app/harnesses/mcp.py`, `back-python/app/harnesses/models.py`, `back-python/app/harnesses/openai_client.py`, `back-python/app/harnesses/router.py`, `back-python/app/harnesses/service.py` |
| `app.harnesses` | `app.services` | `back-python/app/harnesses/driver.py`, `back-python/app/harnesses/mcp.py`, `back-python/app/harnesses/openai_client.py` |
| `app.harnesses` | `core.authorize` | `back-python/app/harnesses/router.py` |
| `app.harnesses` | `core.database` | `back-python/app/harnesses/configuration.py`, `back-python/app/harnesses/models.py`, `back-python/app/harnesses/service.py` |
| `app.harnesses` | `core.dbadmin` | `back-python/app/harnesses/dbadmin.py` |
| `app.harnesses` | `core.params` | `back-python/app/harnesses/openai_client.py` |
| `app.harnesses` | `core.util` | `back-python/app/harnesses/driver.py`, `back-python/app/harnesses/service.py` |
| `app.image` | `app.file_share` | `back-python/app/image/mcp.py` |
| `app.image` | `app.llm` | `back-python/app/image/image_service.py`, `back-python/app/image/mcp.py` |
| `app.image` | `app.services` | `back-python/app/image/mcp.py` |
| `app.image` | `core.document` | `back-python/app/image/mcp.py` |
| `app.image` | `core.i18n` | `back-python/app/image/image_service.py`, `back-python/app/image/mcp.py`, `back-python/app/image/transport.py` |
| `app.image` | `core.util` | `back-python/app/image/image_service.py`, `back-python/app/image/mcp.py`, `back-python/app/image/transport.py` |
| `app.incident` | `app.services` | `back-python/app/incident/mcp.py` |
| `app.incident` | `core.authorize` | `back-python/app/incident/router.py` |
| `app.incident` | `core.database` | `back-python/app/incident/models.py`, `back-python/app/incident/retention.py`, `back-python/app/incident/service.py` |
| `app.incident` | `core.failure_journal` | `back-python/app/incident/__init__.py`, `back-python/app/incident/contracts.py`, `back-python/app/incident/service.py` |
| `app.incident` | `core.params` | `back-python/app/incident/retention.py` |
| `app.lab` | `app.agent` | `back-python/app/lab/contracts.py`, `back-python/app/lab/dispatcher_evaluation_service.py`, `back-python/app/lab/evaluation_service.py`, `back-python/app/lab/evidence_service.py`, `back-python/app/lab/executor_prompt_service.py`, `back-python/app/lab/mechanism_evaluation_service.py`, `back-python/app/lab/mechanism_registry.py`, `back-python/app/lab/objective_checks.py`, `back-python/app/lab/operation_execution.py`, `back-python/app/lab/operations.py`, `back-python/app/lab/process_evaluation.py`, `back-python/app/lab/process_evaluation_router.py`, `back-python/app/lab/router.py`, `back-python/app/lab/schemas.py` |
| `app.lab` | `app.connection` | `back-python/app/lab/mcp_access.py`, `back-python/app/lab/mechanism_evaluation_service.py`, `back-python/app/lab/operations.py`, `back-python/app/lab/process_evaluation.py` |
| `app.lab` | `app.conversation` | `back-python/app/lab/mechanism_evaluation_service.py`, `back-python/app/lab/operations.py` |
| `app.lab` | `app.dataset` | `back-python/app/lab/process_evaluation.py`, `back-python/app/lab/process_evaluation_router.py` |
| `app.lab` | `app.dream` | `back-python/app/lab/contracts.py`, `back-python/app/lab/mechanism_evaluation_service.py`, `back-python/app/lab/mechanism_registry.py`, `back-python/app/lab/run_inference.py`, `back-python/app/lab/schemas.py`, `back-python/app/lab/synthetic_service.py` |
| `app.lab` | `app.goal` | `back-python/app/lab/mechanism_evaluation_service.py`, `back-python/app/lab/mechanism_registry.py` |
| `app.lab` | `app.llm` | `back-python/app/lab/analysis_service.py`, `back-python/app/lab/cost_report.py`, `back-python/app/lab/dispatcher_evaluation_service.py`, `back-python/app/lab/evaluation_service.py`, `back-python/app/lab/evidence_service.py`, `back-python/app/lab/inference_profile.py`, `back-python/app/lab/judgment_service.py`, `back-python/app/lab/mechanism_evaluation_service.py`, `back-python/app/lab/mechanism_registry.py`, `back-python/app/lab/operation_execution.py`, `back-python/app/lab/operation_worker.py`, `back-python/app/lab/operations.py`, `back-python/app/lab/process_evaluation.py`, `back-python/app/lab/run_claims.py`, `back-python/app/lab/run_inference.py`, `back-python/app/lab/synthetic_service.py` |
| `app.lab` | `app.memory` | `back-python/app/lab/mechanism_evaluation_service.py` |
| `app.lab` | `app.messenger` | `back-python/app/lab/mechanism_evaluation_service.py`, `back-python/app/lab/operations.py` |
| `app.lab` | `app.process` | `back-python/app/lab/evidence_service.py`, `back-python/app/lab/mechanism_evaluation_service.py`, `back-python/app/lab/process_evaluation.py` |
| `app.lab` | `app.services` | `back-python/app/lab/evidence_service.py`, `back-python/app/lab/mcp.py`, `back-python/app/lab/mcp_access.py`, `back-python/app/lab/mcp_service.py`, `back-python/app/lab/mechanism_registry.py`, `back-python/app/lab/operation_execution.py`, `back-python/app/lab/operation_worker.py`, `back-python/app/lab/operations.py`, `back-python/app/lab/run_claims.py` |
| `app.lab` | `app.skill` | `back-python/app/lab/evidence_service.py` |
| `app.lab` | `app.topic` | `back-python/app/lab/contracts.py`, `back-python/app/lab/mechanism_evaluation_service.py`, `back-python/app/lab/mechanism_registry.py`, `back-python/app/lab/schemas.py`, `back-python/app/lab/synthetic_service.py` |
| `app.lab` | `app.voice` | `back-python/app/lab/mechanism_evaluation_service.py` |
| `app.lab` | `app.work` | `back-python/app/lab/dispatcher_evaluation_service.py`, `back-python/app/lab/evaluation_service.py`, `back-python/app/lab/evidence_service.py`, `back-python/app/lab/judgment_service.py`, `back-python/app/lab/mechanism_evaluation_service.py`, `back-python/app/lab/operations.py` |
| `app.lab` | `core.authorize` | `back-python/app/lab/access.py`, `back-python/app/lab/assertions.py`, `back-python/app/lab/process_evaluation_router.py`, `back-python/app/lab/router.py` |
| `app.lab` | `core.database` | `back-python/app/lab/agent_review_service.py`, `back-python/app/lab/capture_service.py`, `back-python/app/lab/comparison_evidence.py`, `back-python/app/lab/comparison_service.py`, `back-python/app/lab/comparison_summary.py`, `back-python/app/lab/cost_report.py`, `back-python/app/lab/dataset_counts.py`, `back-python/app/lab/diagnosis_service.py`, `back-python/app/lab/dispatcher_evaluation_service.py`, `back-python/app/lab/evaluation_service.py`, `back-python/app/lab/evidence_service.py`, `back-python/app/lab/human_review_service.py`, `back-python/app/lab/judge_repeatability.py`, `back-python/app/lab/judgment_service.py`, `back-python/app/lab/mcp_access.py`, `back-python/app/lab/mcp_service.py`, `back-python/app/lab/mechanism_evaluation_service.py`, `back-python/app/lab/models.py`, `back-python/app/lab/operation_execution.py`, `back-python/app/lab/operation_models.py`, `back-python/app/lab/operation_store.py`, `back-python/app/lab/operation_worker.py`, `back-python/app/lab/operations.py`, `back-python/app/lab/process_evaluation.py`, `back-python/app/lab/process_evaluation_models.py`, `back-python/app/lab/run_claims.py`, `back-python/app/lab/run_lease.py`, `back-python/app/lab/run_publication.py`, `back-python/app/lab/synthetic_service.py`, `back-python/app/lab/transactions.py` |
| `app.lab` | `core.i18n` | `back-python/app/lab/analysis_service.py`, `back-python/app/lab/diagnosis_service.py`, `back-python/app/lab/dispatcher_evaluation_service.py`, `back-python/app/lab/evaluation_service.py`, `back-python/app/lab/human_review_service.py`, `back-python/app/lab/judgment_service.py`, `back-python/app/lab/mechanism_evaluation_service.py`, `back-python/app/lab/router.py`, `back-python/app/lab/synthetic_service.py` |
| `app.lab` | `core.params` | `back-python/app/lab/evidence_service.py`, `back-python/app/lab/executor_prompt_service.py` |
| `app.lab` | `core.scheduling` | `back-python/app/lab/__init__.py` |
| `app.lab` | `core.user` | `back-python/app/lab/human_review_service.py`, `back-python/app/lab/operations.py`, `back-python/app/lab/process_evaluation.py` |
| `app.lab` | `core.util` | `back-python/app/lab/mechanism_registry.py`, `back-python/app/lab/synthetic_service.py` |
| `app.llm` | `app.agent` | `back-python/app/llm/anthropic_router.py`, `back-python/app/llm/anthropic_service.py`, `back-python/app/llm/call_router.py`, `back-python/app/llm/contracts.py`, `back-python/app/llm/dataset_usage.py`, `back-python/app/llm/decision_service.py`, `back-python/app/llm/events.py`, `back-python/app/llm/facade.py`, `back-python/app/llm/inference_execution.py`, `back-python/app/llm/inference_facade.py`, `back-python/app/llm/inference_journal.py`, `back-python/app/llm/inference_store.py`, `back-python/app/llm/llm_call_service.py`, `back-python/app/llm/llm_service.py`, `back-python/app/llm/mcp.py`, `back-python/app/llm/profile_fallback.py`, `back-python/app/llm/protocol_inference.py`, `back-python/app/llm/proxy_service.py`, `back-python/app/llm/runtime_correlation.py`, `back-python/app/llm/text_inference.py`, `back-python/app/llm/tts_service.py` |
| `app.llm` | `app.connection` | `back-python/app/llm/events.py`, `back-python/app/llm/llm_call_service.py` |
| `app.llm` | `app.conversation` | `back-python/app/llm/budget.py`, `back-python/app/llm/cost_report.py`, `back-python/app/llm/embedded_runtime.py`, `back-python/app/llm/events.py`, `back-python/app/llm/facade.py`, `back-python/app/llm/inference_store.py`, `back-python/app/llm/llm_call_service.py`, `back-python/app/llm/runtime_correlation.py`, `back-python/app/llm/subscription_policy.py` |
| `app.llm` | `app.file_share` | `back-python/app/llm/document_analysis.py`, `back-python/app/llm/document_evidence.py`, `back-python/app/llm/document_service.py` |
| `app.llm` | `app.mcp` | `back-python/app/llm/anthropic_router.py`, `back-python/app/llm/call_router.py` |
| `app.llm` | `app.messenger` | `back-python/app/llm/budget.py`, `back-python/app/llm/events.py`, `back-python/app/llm/llm_call_service.py`, `back-python/app/llm/subscription_policy.py` |
| `app.llm` | `app.process` | `back-python/app/llm/anthropic_router.py`, `back-python/app/llm/call_router.py`, `back-python/app/llm/events.py`, `back-python/app/llm/llm_call_service.py`, `back-python/app/llm/mcp.py`, `back-python/app/llm/runtime_correlation.py`, `back-python/app/llm/subscription_policy.py` |
| `app.llm` | `app.services` | `back-python/app/llm/anthropic_router.py`, `back-python/app/llm/call_router.py`, `back-python/app/llm/document_service.py`, `back-python/app/llm/mcp.py`, `back-python/app/llm/runtime_correlation.py` |
| `app.llm` | `app.work` | `back-python/app/llm/embedded_runtime.py`, `back-python/app/llm/events.py`, `back-python/app/llm/inference_store.py`, `back-python/app/llm/llm_call_service.py`, `back-python/app/llm/mcp.py`, `back-python/app/llm/proxy_service.py`, `back-python/app/llm/retention.py`, `back-python/app/llm/runtime_correlation.py`, `back-python/app/llm/subscription_policy.py` |
| `app.llm` | `core.authorize` | `back-python/app/llm/anthropic_router.py`, `back-python/app/llm/budget_router.py`, `back-python/app/llm/call_router.py`, `back-python/app/llm/dataset_usage.py`, `back-python/app/llm/personal_router.py`, `back-python/app/llm/profile_inference_router.py`, `back-python/app/llm/profile_router.py`, `back-python/app/llm/provider_router.py` |
| `app.llm` | `core.database` | `back-python/app/llm/anthropic_router.py`, `back-python/app/llm/budget.py`, `back-python/app/llm/budget_models.py`, `back-python/app/llm/budget_router.py`, `back-python/app/llm/call_router.py`, `back-python/app/llm/cost_report.py`, `back-python/app/llm/dataset_usage.py`, `back-python/app/llm/document_evidence.py`, `back-python/app/llm/document_service.py`, `back-python/app/llm/document_store.py`, `back-python/app/llm/events.py`, `back-python/app/llm/facade.py`, `back-python/app/llm/inference_execution.py`, `back-python/app/llm/inference_journal.py`, `back-python/app/llm/inference_notifications.py`, `back-python/app/llm/inference_store.py`, `back-python/app/llm/llm_call_service.py`, `back-python/app/llm/llm_provider_service.py`, `back-python/app/llm/llm_service.py`, `back-python/app/llm/mcp.py`, `back-python/app/llm/models.py`, `back-python/app/llm/personal_service.py`, `back-python/app/llm/pricing_sync.py`, `back-python/app/llm/profile_gateway.py`, `back-python/app/llm/profile_models.py`, `back-python/app/llm/profile_service.py`, `back-python/app/llm/protocol_inference.py`, `back-python/app/llm/provider_capacity.py`, `back-python/app/llm/provider_models.py`, `back-python/app/llm/provider_permits.py`, `back-python/app/llm/provider_router.py`, `back-python/app/llm/proxy_service.py`, `back-python/app/llm/retention.py`, `back-python/app/llm/structured_service.py`, `back-python/app/llm/subscription_policy.py`, `back-python/app/llm/text_inference.py` |
| `app.llm` | `core.dbadmin` | `back-python/app/llm/dbadmin.py`, `back-python/app/llm/initial_configuration.py` |
| `app.llm` | `core.document` | `back-python/app/llm/document_analysis.py`, `back-python/app/llm/document_budget.py`, `back-python/app/llm/document_input.py`, `back-python/app/llm/document_rag.py` |
| `app.llm` | `core.failure_journal` | `back-python/app/llm/llm_call_service.py` |
| `app.llm` | `core.i18n` | `back-python/app/llm/anthropic_router.py`, `back-python/app/llm/anthropic_service.py`, `back-python/app/llm/budget_router.py`, `back-python/app/llm/call_router.py`, `back-python/app/llm/llm_call_service.py`, `back-python/app/llm/llm_provider_service.py`, `back-python/app/llm/llm_service.py`, `back-python/app/llm/personal_router.py`, `back-python/app/llm/profile_gateway.py`, `back-python/app/llm/profile_inference_router.py`, `back-python/app/llm/profile_router.py`, `back-python/app/llm/profile_service.py`, `back-python/app/llm/provider_quota.py`, `back-python/app/llm/provider_router.py`, `back-python/app/llm/proxy_service.py`, `back-python/app/llm/resource_discovery.py`, `back-python/app/llm/runtime_correlation.py`, `back-python/app/llm/subscription_policy.py` |
| `app.llm` | `core.params` | `back-python/app/llm/call_deadline.py`, `back-python/app/llm/dbadmin.py`, `back-python/app/llm/llm_call_service.py`, `back-python/app/llm/profile_service.py`, `back-python/app/llm/retention.py` |
| `app.llm` | `core.scheduling` | `back-python/app/llm/__init__.py` |
| `app.llm` | `core.team` | `back-python/app/llm/budget_router.py` |
| `app.llm` | `core.user` | `back-python/app/llm/anthropic_router.py`, `back-python/app/llm/budget_router.py`, `back-python/app/llm/call_router.py`, `back-python/app/llm/dataset_usage.py`, `back-python/app/llm/document_service.py`, `back-python/app/llm/events.py`, `back-python/app/llm/inference_execution.py`, `back-python/app/llm/llm_call_service.py`, `back-python/app/llm/llm_provider_service.py`, `back-python/app/llm/personal_router.py`, `back-python/app/llm/profile_inference.py`, `back-python/app/llm/provider_router.py`, `back-python/app/llm/subscription_policy.py` |
| `app.llm` | `core.util` | `back-python/app/llm/document_analysis.py`, `back-python/app/llm/document_input.py`, `back-python/app/llm/document_rag.py`, `back-python/app/llm/document_responses.py`, `back-python/app/llm/embedded_runtime.py`, `back-python/app/llm/embedding_service.py`, `back-python/app/llm/generation_capacity.py`, `back-python/app/llm/handlers/openai_compatible.py`, `back-python/app/llm/image_generation_service.py`, `back-python/app/llm/image_trace.py`, `back-python/app/llm/inference_execution.py`, `back-python/app/llm/llm_call_service.py`, `back-python/app/llm/llm_provider_service.py`, `back-python/app/llm/media_facade.py`, `back-python/app/llm/media_transport.py`, `back-python/app/llm/message_cleanup.py`, `back-python/app/llm/personal_service.py`, `back-python/app/llm/pricing_sync.py`, `back-python/app/llm/protocol_inference.py`, `back-python/app/llm/provider_quota.py`, `back-python/app/llm/proxy_service.py`, `back-python/app/llm/responses_stream.py`, `back-python/app/llm/responses_trace.py`, `back-python/app/llm/runtime_correlation.py`, `back-python/app/llm/trace.py`, `back-python/app/llm/transcription_service.py`, `back-python/app/llm/tts_service.py` |
| `app.mcp` | `app.agent` | `back-python/app/mcp/router.py` |
| `app.mcp` | `app.services` | `back-python/app/mcp/router.py`, `back-python/app/mcp/runtime_adapter.py` |
| `app.mcp` | `core.authorize` | `back-python/app/mcp/router.py` |
| `app.mcp` | `core.database` | `back-python/app/mcp/models.py`, `back-python/app/mcp/router.py`, `back-python/app/mcp/runtime_adapter.py`, `back-python/app/mcp/service.py` |
| `app.mcp` | `core.i18n` | `back-python/app/mcp/router.py` |
| `app.mcp` | `core.user` | `back-python/app/mcp/router.py` |
| `app.mcp` | `core.util` | `back-python/app/mcp/models.py`, `back-python/app/mcp/service.py` |
| `app.memory` | `app.agent` | `back-python/app/memory/access.py`, `back-python/app/memory/assertions.py`, `back-python/app/memory/automation.py`, `back-python/app/memory/bootstrap.py`, `back-python/app/memory/coexist_events.py`, `back-python/app/memory/conversation_summary.py`, `back-python/app/memory/dream_actions.py`, `back-python/app/memory/events.py`, `back-python/app/memory/graph_state.py`, `back-python/app/memory/mcp.py`, `back-python/app/memory/recall_scope.py`, `back-python/app/memory/router.py`, `back-python/app/memory/service.py`, `back-python/app/memory/source_projection.py` |
| `app.memory` | `app.conversation` | `back-python/app/memory/link_reconciliation.py`, `back-python/app/memory/recall_scope.py`, `back-python/app/memory/service.py` |
| `app.memory` | `app.document` | `back-python/app/memory/access.py`, `back-python/app/memory/acquisition_service.py`, `back-python/app/memory/admission.py`, `back-python/app/memory/attachment_analysis.py`, `back-python/app/memory/attachment_description.py`, `back-python/app/memory/automation.py`, `back-python/app/memory/bootstrap.py`, `back-python/app/memory/document_projection.py`, `back-python/app/memory/document_structure.py`, `back-python/app/memory/dream_actions.py`, `back-python/app/memory/facade.py`, `back-python/app/memory/maintenance.py`, `back-python/app/memory/models.py`, `back-python/app/memory/router.py`, `back-python/app/memory/schemas.py`, `back-python/app/memory/semantic_index.py`, `back-python/app/memory/service.py`, `back-python/app/memory/source_access.py` |
| `app.memory` | `app.goal` | `back-python/app/memory/bootstrap.py`, `back-python/app/memory/coexist_events.py`, `back-python/app/memory/link_reconciliation.py`, `back-python/app/memory/source_projection.py` |
| `app.memory` | `app.llm` | `back-python/app/memory/__init__.py`, `back-python/app/memory/acquisition_service.py`, `back-python/app/memory/coexist_events.py`, `back-python/app/memory/conversation_summary.py`, `back-python/app/memory/embedding.py` |
| `app.memory` | `app.process` | `back-python/app/memory/link_reconciliation.py`, `back-python/app/memory/process_projection.py` |
| `app.memory` | `app.services` | `back-python/app/memory/mcp.py` |
| `app.memory` | `app.topic` | `back-python/app/memory/coexist_events.py`, `back-python/app/memory/link_reconciliation.py` |
| `app.memory` | `app.voice` | `back-python/app/memory/automation.py` |
| `app.memory` | `app.work` | `back-python/app/memory/automation.py`, `back-python/app/memory/coexist_events.py`, `back-python/app/memory/link_reconciliation.py`, `back-python/app/memory/mcp.py`, `back-python/app/memory/recall_scope.py`, `back-python/app/memory/service.py` |
| `app.memory` | `core.authorize` | `back-python/app/memory/assertions.py`, `back-python/app/memory/router.py` |
| `app.memory` | `core.database` | `back-python/app/memory/access.py`, `back-python/app/memory/acquisition_service.py`, `back-python/app/memory/admission.py`, `back-python/app/memory/agenda.py`, `back-python/app/memory/attachment_analysis.py`, `back-python/app/memory/attachment_description.py`, `back-python/app/memory/automation.py`, `back-python/app/memory/catalogue_projection.py`, `back-python/app/memory/coexist_events.py`, `back-python/app/memory/contact_directory.py`, `back-python/app/memory/deduplication.py`, `back-python/app/memory/document_projection.py`, `back-python/app/memory/document_structure.py`, `back-python/app/memory/dream_actions.py`, `back-python/app/memory/events.py`, `back-python/app/memory/facade.py`, `back-python/app/memory/graph_state.py`, `back-python/app/memory/html_migration.py`, `back-python/app/memory/inline_content.py`, `back-python/app/memory/library_queries.py`, `back-python/app/memory/link_reconciliation.py`, `back-python/app/memory/maintenance.py`, `back-python/app/memory/media_analysis.py`, `back-python/app/memory/messenger_contact.py`, `back-python/app/memory/models.py`, `back-python/app/memory/native_content.py`, `back-python/app/memory/process_projection.py`, `back-python/app/memory/query_policy.py`, `back-python/app/memory/recall_scope.py`, `back-python/app/memory/retrieval.py`, `back-python/app/memory/semantic_index.py`, `back-python/app/memory/service.py`, `back-python/app/memory/source_access.py`, `back-python/app/memory/source_projection.py`, `back-python/app/memory/topic_maintenance.py`, `back-python/app/memory/topic_ranking.py`, `back-python/app/memory/urls.py`, `back-python/app/memory/usage.py`, `back-python/app/memory/vector.py` |
| `app.memory` | `core.dbadmin` | `back-python/app/memory/content_migration.py`, `back-python/app/memory/dbadmin.py`, `back-python/app/memory/file_attributes_migration.py`, `back-python/app/memory/html_migration.py`, `back-python/app/memory/url_migration.py` |
| `app.memory` | `core.i18n` | `back-python/app/memory/automation.py`, `back-python/app/memory/mcp.py` |
| `app.memory` | `core.params` | `back-python/app/memory/acquisition_service.py`, `back-python/app/memory/automation.py`, `back-python/app/memory/bootstrap.py`, `back-python/app/memory/contact_policy.py`, `back-python/app/memory/context.py`, `back-python/app/memory/deduplication.py`, `back-python/app/memory/facade.py`, `back-python/app/memory/maintenance.py`, `back-python/app/memory/retrieval.py`, `back-python/app/memory/router.py`, `back-python/app/memory/service.py` |
| `app.memory` | `core.storage` | `back-python/app/memory/__init__.py`, `back-python/app/memory/attachment_analysis.py`, `back-python/app/memory/attachment_description.py`, `back-python/app/memory/automation.py`, `back-python/app/memory/catalogue_projection.py`, `back-python/app/memory/content_migration.py`, `back-python/app/memory/contracts.py`, `back-python/app/memory/document_structure.py`, `back-python/app/memory/html_migration.py`, `back-python/app/memory/inline_content.py`, `back-python/app/memory/native_content.py`, `back-python/app/memory/semantic_index.py`, `back-python/app/memory/service.py`, `back-python/app/memory/source_projection.py`, `back-python/app/memory/storage_reconciliation.py` |
| `app.memory` | `core.team` | `back-python/app/memory/bootstrap.py` |
| `app.memory` | `core.user` | `back-python/app/memory/access.py`, `back-python/app/memory/coexist_events.py`, `back-python/app/memory/contact_directory.py`, `back-python/app/memory/events.py`, `back-python/app/memory/maintenance.py`, `back-python/app/memory/router.py`, `back-python/app/memory/service.py` |
| `app.memory` | `core.util` | `back-python/app/memory/acquisition_service.py`, `back-python/app/memory/agenda.py`, `back-python/app/memory/attachment_analysis.py`, `back-python/app/memory/attachment_description.py`, `back-python/app/memory/catalogue_projection.py`, `back-python/app/memory/contact_policy.py`, `back-python/app/memory/content_migration.py`, `back-python/app/memory/context.py`, `back-python/app/memory/document_structure.py`, `back-python/app/memory/file_facade.py`, `back-python/app/memory/html_migration.py`, `back-python/app/memory/maintenance.py`, `back-python/app/memory/models.py`, `back-python/app/memory/passages.py`, `back-python/app/memory/relevance.py`, `back-python/app/memory/router.py`, `back-python/app/memory/service.py`, `back-python/app/memory/source_chronology.py`, `back-python/app/memory/source_projection.py`, `back-python/app/memory/storage_reconciliation.py`, `back-python/app/memory/temporal.py`, `back-python/app/memory/topic_maintenance.py` |
| `app.messenger` | `app.agent` | `back-python/app/messenger/agent_identity.py`, `back-python/app/messenger/contact_access.py`, `back-python/app/messenger/mcp.py`, `back-python/app/messenger/native_facade.py`, `back-python/app/messenger/native_resources.py`, `back-python/app/messenger/permission_delivery.py`, `back-python/app/messenger/permission_router.py`, `back-python/app/messenger/permissions.py`, `back-python/app/messenger/router.py`, `back-python/app/messenger/schemas.py`, `back-python/app/messenger/service.py`, `back-python/app/messenger/session.py` |
| `app.messenger` | `app.connection` | `back-python/app/messenger/configuration.py`, `back-python/app/messenger/connection_diagnostics.py`, `back-python/app/messenger/contact_access.py`, `back-python/app/messenger/contact_memory.py`, `back-python/app/messenger/directory.py`, `back-python/app/messenger/ingest.py`, `back-python/app/messenger/journal.py`, `back-python/app/messenger/mcp.py`, `back-python/app/messenger/native_facade.py`, `back-python/app/messenger/native_interactions.py`, `back-python/app/messenger/permission_delivery.py`, `back-python/app/messenger/service.py`, `back-python/app/messenger/session.py` |
| `app.messenger` | `app.conversation` | `back-python/app/messenger/contact_memory.py`, `back-python/app/messenger/journal.py`, `back-python/app/messenger/service.py` |
| `app.messenger` | `app.file_share` | `back-python/app/messenger/journal.py`, `back-python/app/messenger/link_preview.py`, `back-python/app/messenger/mcp.py`, `back-python/app/messenger/native_resources.py` |
| `app.messenger` | `app.llm` | `back-python/app/messenger/ingest.py`, `back-python/app/messenger/mcp.py` |
| `app.messenger` | `app.memory` | `back-python/app/messenger/agent_identity.py`, `back-python/app/messenger/contact_memory.py`, `back-python/app/messenger/service.py` |
| `app.messenger` | `app.services` | `back-python/app/messenger/__init__.py`, `back-python/app/messenger/configuration.py`, `back-python/app/messenger/connection_diagnostics.py`, `back-python/app/messenger/contact_access.py`, `back-python/app/messenger/contact_memory.py`, `back-python/app/messenger/contracts.py`, `back-python/app/messenger/directory.py`, `back-python/app/messenger/journal.py`, `back-python/app/messenger/mcp.py`, `back-python/app/messenger/native_facade.py`, `back-python/app/messenger/native_interactions.py`, `back-python/app/messenger/permission_delivery.py`, `back-python/app/messenger/service.py`, `back-python/app/messenger/session.py`, `back-python/app/messenger/user_service.py` |
| `app.messenger` | `app.work` | `back-python/app/messenger/contact_memory.py`, `back-python/app/messenger/inbound.py`, `back-python/app/messenger/mcp.py`, `back-python/app/messenger/service.py` |
| `app.messenger` | `core.authorize` | `back-python/app/messenger/interactions.py`, `back-python/app/messenger/native_facade.py`, `back-python/app/messenger/native_resources.py`, `back-python/app/messenger/permission_router.py`, `back-python/app/messenger/permissions.py`, `back-python/app/messenger/router.py` |
| `app.messenger` | `core.database` | `back-python/app/messenger/configuration.py`, `back-python/app/messenger/contact_access.py`, `back-python/app/messenger/contact_memory.py`, `back-python/app/messenger/events.py`, `back-python/app/messenger/facade.py`, `back-python/app/messenger/inbound.py`, `back-python/app/messenger/ingest.py`, `back-python/app/messenger/interactions.py`, `back-python/app/messenger/journal.py`, `back-python/app/messenger/mcp.py`, `back-python/app/messenger/models.py`, `back-python/app/messenger/native_facade.py`, `back-python/app/messenger/native_interactions.py`, `back-python/app/messenger/native_resources.py`, `back-python/app/messenger/permission_delivery.py`, `back-python/app/messenger/permissions.py`, `back-python/app/messenger/room_service.py`, `back-python/app/messenger/service.py`, `back-python/app/messenger/session.py`, `back-python/app/messenger/user_service.py`, `back-python/app/messenger/voice_journal.py` |
| `app.messenger` | `core.dbadmin` | `back-python/app/messenger/dbadmin.py` |
| `app.messenger` | `core.document` | `back-python/app/messenger/ingest.py` |
| `app.messenger` | `core.i18n` | `back-python/app/messenger/ingest.py`, `back-python/app/messenger/interactions.py`, `back-python/app/messenger/mcp.py`, `back-python/app/messenger/native_facade.py`, `back-python/app/messenger/native_interactions.py`, `back-python/app/messenger/permissions.py`, `back-python/app/messenger/service.py` |
| `app.messenger` | `core.params` | `back-python/app/messenger/configuration.py`, `back-python/app/messenger/facade.py`, `back-python/app/messenger/ingest.py`, `back-python/app/messenger/link_preview.py`, `back-python/app/messenger/mcp.py`, `back-python/app/messenger/service.py`, `back-python/app/messenger/session.py` |
| `app.messenger` | `core.storage` | `back-python/app/messenger/journal.py`, `back-python/app/messenger/native_facade.py` |
| `app.messenger` | `core.user` | `back-python/app/messenger/interactions.py`, `back-python/app/messenger/native_facade.py`, `back-python/app/messenger/native_resources.py`, `back-python/app/messenger/permission_router.py`, `back-python/app/messenger/permissions.py` |
| `app.messenger` | `core.util` | `back-python/app/messenger/ingest.py`, `back-python/app/messenger/interface.py`, `back-python/app/messenger/link_preview.py`, `back-python/app/messenger/native_facade.py` |
| `app.multimedia` | `app.agent` | `back-python/app/multimedia/generation_execution.py`, `back-python/app/multimedia/router.py` |
| `app.multimedia` | `app.audio` | `back-python/app/multimedia/transcripts.py` |
| `app.multimedia` | `app.file_share` | `back-python/app/multimedia/delivery.py`, `back-python/app/multimedia/generation_execution.py`, `back-python/app/multimedia/provider_results.py`, `back-python/app/multimedia/service.py`, `back-python/app/multimedia/transcripts.py`, `back-python/app/multimedia/video_frames.py` |
| `app.multimedia` | `app.llm` | `back-python/app/multimedia/generation_execution.py`, `back-python/app/multimedia/generation_service.py`, `back-python/app/multimedia/generation_worker.py`, `back-python/app/multimedia/mcp.py`, `back-python/app/multimedia/provider_results.py`, `back-python/app/multimedia/service.py`, `back-python/app/multimedia/transcripts.py`, `back-python/app/multimedia/video_frames.py` |
| `app.multimedia` | `app.services` | `back-python/app/multimedia/generation_service.py`, `back-python/app/multimedia/generation_worker.py`, `back-python/app/multimedia/mcp.py`, `back-python/app/multimedia/service.py` |
| `app.multimedia` | `core.authorize` | `back-python/app/multimedia/router.py` |
| `app.multimedia` | `core.database` | `back-python/app/multimedia/delivery.py`, `back-python/app/multimedia/generation_execution.py`, `back-python/app/multimedia/generation_service.py`, `back-python/app/multimedia/generation_store.py`, `back-python/app/multimedia/generation_worker.py`, `back-python/app/multimedia/models.py`, `back-python/app/multimedia/provider_results.py`, `back-python/app/multimedia/router.py` |
| `app.multimedia` | `core.user` | `back-python/app/multimedia/generation_service.py` |
| `app.multimedia` | `core.util` | `back-python/app/multimedia/generation_execution.py`, `back-python/app/multimedia/generation_worker.py`, `back-python/app/multimedia/provider_results.py`, `back-python/app/multimedia/service.py`, `back-python/app/multimedia/video_frames.py` |
| `app.onboarding` | `app.agent` | `back-python/app/onboarding/router.py`, `back-python/app/onboarding/services.py` |
| `app.onboarding` | `app.connection` | `back-python/app/onboarding/services.py` |
| `app.onboarding` | `app.llm` | `back-python/app/onboarding/services.py` |
| `app.onboarding` | `app.messenger` | `back-python/app/onboarding/services.py` |
| `app.onboarding` | `app.process` | `back-python/app/onboarding/services.py` |
| `app.onboarding` | `app.services` | `back-python/app/onboarding/services.py` |
| `app.onboarding` | `app.skill` | `back-python/app/onboarding/services.py` |
| `app.onboarding` | `core.authorize` | `back-python/app/onboarding/router.py` |
| `app.onboarding` | `core.database` | `back-python/app/onboarding/router.py`, `back-python/app/onboarding/services.py` |
| `app.onboarding` | `core.params` | `back-python/app/onboarding/router.py` |
| `app.onboarding` | `core.user` | `back-python/app/onboarding/router.py` |
| `app.plugin` | `app.services` | `back-python/app/plugin/bundles.py`, `back-python/app/plugin/service.py` |
| `app.plugin` | `core.authorize` | `back-python/app/plugin/router.py` |
| `app.plugin` | `core.database` | `back-python/app/plugin/models.py`, `back-python/app/plugin/service.py` |
| `app.plugin` | `core.secrets` | `back-python/app/plugin/runtime.py` |
| `app.plugin` | `core.update_diagnostics` | `back-python/app/plugin/service.py` |
| `app.plugin` | `core.user` | `back-python/app/plugin/service.py` |
| `app.plugin` | `core.util` | `back-python/app/plugin/runtime.py` |
| `app.process` | `app.agent` | `back-python/app/process/catalogue.py`, `back-python/app/process/dataset_usage.py`, `back-python/app/process/events.py`, `back-python/app/process/facade.py`, `back-python/app/process/input_editing.py`, `back-python/app/process/input_preparation.py`, `back-python/app/process/input_provenance.py`, `back-python/app/process/mcp.py`, `back-python/app/process/native_access.py`, `back-python/app/process/native_actors.py`, `back-python/app/process/native_definitions.py`, `back-python/app/process/native_router.py`, `back-python/app/process/native_runs.py`, `back-python/app/process/native_sharing.py`, `back-python/app/process/process_service.py`, `back-python/app/process/resource_facade.py`, `back-python/app/process/resource_previews.py`, `back-python/app/process/router.py`, `back-python/app/process/run_resources.py`, `back-python/app/process/wait_events.py` |
| `app.process` | `app.console` | `back-python/app/process/native_engine.py`, `back-python/app/process/process_service.py`, `back-python/app/process/router.py` |
| `app.process` | `app.dataset` | `back-python/app/process/values.py` |
| `app.process` | `app.document` | `back-python/app/process/definition_migration.py`, `back-python/app/process/facade.py`, `back-python/app/process/run_data.py`, `back-python/app/process/run_resources.py` |
| `app.process` | `app.file_share` | `back-python/app/process/facade.py`, `back-python/app/process/input_provenance.py`, `back-python/app/process/native_engine.py`, `back-python/app/process/native_router.py`, `back-python/app/process/process_service.py`, `back-python/app/process/router.py`, `back-python/app/process/run_data.py`, `back-python/app/process/run_resources.py`, `back-python/app/process/values.py` |
| `app.process` | `app.llm` | `back-python/app/process/__init__.py`, `back-python/app/process/agent_capabilities.py`, `back-python/app/process/bpmn.py`, `back-python/app/process/dbadmin.py`, `back-python/app/process/llm_decisions.py`, `back-python/app/process/native_router.py`, `back-python/app/process/native_runs.py`, `back-python/app/process/process_service.py` |
| `app.process` | `app.memory` | `back-python/app/process/events.py`, `back-python/app/process/native_actors.py`, `back-python/app/process/native_router.py`, `back-python/app/process/native_runs.py`, `back-python/app/process/router.py` |
| `app.process` | `app.services` | `back-python/app/process/__init__.py`, `back-python/app/process/activity_jobs.py`, `back-python/app/process/bpmn.py`, `back-python/app/process/catalogue.py`, `back-python/app/process/code_broker.py`, `back-python/app/process/dbadmin.py`, `back-python/app/process/facade.py`, `back-python/app/process/input_preparation.py`, `back-python/app/process/mcp.py`, `back-python/app/process/native_access.py`, `back-python/app/process/native_definitions.py`, `back-python/app/process/native_engine.py`, `back-python/app/process/native_runs.py`, `back-python/app/process/process_service.py`, `back-python/app/process/resource_facade.py`, `back-python/app/process/run_resources.py` |
| `app.process` | `app.share` | `back-python/app/process/definition_migration.py`, `back-python/app/process/models.py`, `back-python/app/process/native_access.py`, `back-python/app/process/native_router.py`, `back-python/app/process/native_sharing.py` |
| `app.process` | `app.work` | `back-python/app/process/activity_controls.py`, `back-python/app/process/activity_jobs.py`, `back-python/app/process/code_broker.py`, `back-python/app/process/native_engine.py`, `back-python/app/process/process_service.py`, `back-python/app/process/retention.py`, `back-python/app/process/run_observation.py`, `back-python/app/process/run_resources.py` |
| `app.process` | `core.authorize` | `back-python/app/process/dataset_usage.py`, `back-python/app/process/facade.py`, `back-python/app/process/native_access.py`, `back-python/app/process/native_router.py`, `back-python/app/process/native_sharing.py`, `back-python/app/process/router.py` |
| `app.process` | `core.database` | `back-python/app/process/activity_controls.py`, `back-python/app/process/activity_jobs.py`, `back-python/app/process/catalogue.py`, `back-python/app/process/code_broker.py`, `back-python/app/process/dataset_usage.py`, `back-python/app/process/events.py`, `back-python/app/process/export.py`, `back-python/app/process/facade.py`, `back-python/app/process/human_requests.py`, `back-python/app/process/input_editing.py`, `back-python/app/process/input_preparation.py`, `back-python/app/process/input_provenance.py`, `back-python/app/process/interface.py`, `back-python/app/process/llm_decisions.py`, `back-python/app/process/message_dispatch.py`, `back-python/app/process/models.py`, `back-python/app/process/native_actors.py`, `back-python/app/process/native_compensation.py`, `back-python/app/process/native_definitions.py`, `back-python/app/process/native_engine.py`, `back-python/app/process/native_runs.py`, `back-python/app/process/native_sharing.py`, `back-python/app/process/parallel_starts.py`, `back-python/app/process/process_service.py`, `back-python/app/process/progress.py`, `back-python/app/process/query_policy.py`, `back-python/app/process/replacement.py`, `back-python/app/process/resource_facade.py`, `back-python/app/process/resource_previews.py`, `back-python/app/process/retention.py`, `back-python/app/process/retry_planning.py`, `back-python/app/process/run_data.py`, `back-python/app/process/run_observation.py`, `back-python/app/process/run_resources.py`, `back-python/app/process/signal_dispatch.py`, `back-python/app/process/wait_events.py`, `back-python/app/process/workers.py` |
| `app.process` | `core.dbadmin` | `back-python/app/process/dbadmin.py`, `back-python/app/process/definition_migration.py`, `back-python/app/process/document_format_migration.py` |
| `app.process` | `core.i18n` | `back-python/app/process/activity_controls.py`, `back-python/app/process/fake_engine.py`, `back-python/app/process/mcp.py`, `back-python/app/process/process_service.py`, `back-python/app/process/registry.py`, `back-python/app/process/router.py` |
| `app.process` | `core.params` | `back-python/app/process/__init__.py`, `back-python/app/process/input_editing.py`, `back-python/app/process/process_service.py`, `back-python/app/process/retention.py`, `back-python/app/process/router.py`, `back-python/app/process/run_data.py`, `back-python/app/process/workers.py` |
| `app.process` | `core.scheduling` | `back-python/app/process/__init__.py` |
| `app.process` | `core.settings` | `back-python/app/process/remote_python.py` |
| `app.process` | `core.storage` | `back-python/app/process/native_router.py`, `back-python/app/process/process_service.py`, `back-python/app/process/run_data.py`, `back-python/app/process/run_resources.py` |
| `app.process` | `core.user` | `back-python/app/process/activity_controls.py`, `back-python/app/process/dataset_usage.py`, `back-python/app/process/events.py`, `back-python/app/process/facade.py`, `back-python/app/process/input_preparation.py`, `back-python/app/process/native_access.py`, `back-python/app/process/native_actors.py`, `back-python/app/process/native_definitions.py`, `back-python/app/process/process_service.py`, `back-python/app/process/run_observation.py` |
| `app.process` | `core.util` | `back-python/app/process/bpmn.py`, `back-python/app/process/input_editing.py`, `back-python/app/process/native_router.py`, `back-python/app/process/process_service.py`, `back-python/app/process/run_data.py`, `back-python/app/process/run_resources.py` |
| `app.project` | `app.services` | `back-python/app/project/facade.py`, `back-python/app/project/mcp.py` |
| `app.project` | `app.share` | `back-python/app/project/mcp.py` |
| `app.project` | `core.authorize` | `back-python/app/project/facade.py` |
| `app.project` | `core.database` | `back-python/app/project/models.py` |
| `app.project` | `core.user` | `back-python/app/project/events.py`, `back-python/app/project/facade.py` |
| `app.services` | `app.agent` | `back-python/app/services/admin_service.py`, `back-python/app/services/agent_registry.py`, `back-python/app/services/authorization.py`, `back-python/app/services/authorization_notifications.py`, `back-python/app/services/authorization_presentation.py`, `back-python/app/services/authorization_router.py`, `back-python/app/services/builtin_merge.py`, `back-python/app/services/catalog.py`, `back-python/app/services/catalog_refresh_service.py`, `back-python/app/services/connection_functions.py`, `back-python/app/services/conversation_catalog.py`, `back-python/app/services/dbadmin.py`, `back-python/app/services/management_scope.py`, `back-python/app/services/mcp_loader.py`, `back-python/app/services/permission_catalog.py`, `back-python/app/services/resource_effects.py`, `back-python/app/services/router.py`, `back-python/app/services/runtime_authorization.py`, `back-python/app/services/runtime_permissions.py`, `back-python/app/services/skill_generation.py` |
| `app.services` | `app.connection` | `back-python/app/services/admin_access.py`, `back-python/app/services/admin_candidates.py`, `back-python/app/services/admin_contracts.py`, `back-python/app/services/admin_service.py`, `back-python/app/services/agent_registry.py`, `back-python/app/services/authorization.py`, `back-python/app/services/builtin_merge.py`, `back-python/app/services/connection_diagnostics.py`, `back-python/app/services/connection_functions.py`, `back-python/app/services/conversation_catalog.py`, `back-python/app/services/dbadmin.py`, `back-python/app/services/documentation_service.py`, `back-python/app/services/facade.py`, `back-python/app/services/management_scope.py`, `back-python/app/services/mandatory_services.py`, `back-python/app/services/mcp.py`, `back-python/app/services/mcp_authorization.py`, `back-python/app/services/mcp_loader.py`, `back-python/app/services/permission_catalog.py`, `back-python/app/services/protocols.py`, `back-python/app/services/rest.py`, `back-python/app/services/router.py`, `back-python/app/services/service.py`, `back-python/app/services/tool_inventory.py` |
| `app.services` | `app.console` | `back-python/app/services/mcp_loader.py` |
| `app.services` | `app.documentation` | `back-python/app/services/documentation_service.py` |
| `app.services` | `app.file_share` | `back-python/app/services/authorization_presentation.py`, `back-python/app/services/capabilities.py`, `back-python/app/services/facade.py`, `back-python/app/services/parameter_definitions.py`, `back-python/app/services/resource_effects.py`, `back-python/app/services/rest_uploads.py`, `back-python/app/services/router.py`, `back-python/app/services/service.py` |
| `app.services` | `app.llm` | `back-python/app/services/documentation_service.py`, `back-python/app/services/mcp_loader.py`, `back-python/app/services/tool_search_service.py` |
| `app.services` | `app.messenger` | `back-python/app/services/authorization_notifications.py`, `back-python/app/services/capabilities.py`, `back-python/app/services/mcp_loader.py`, `back-python/app/services/service.py` |
| `app.services` | `app.util` | `back-python/app/services/search_tool.py` |
| `app.services` | `app.work` | `back-python/app/services/mcp_loader.py`, `back-python/app/services/resource_effects.py` |
| `app.services` | `core.authorize` | `back-python/app/services/assertions.py`, `back-python/app/services/authorization.py`, `back-python/app/services/authorization_notifications.py`, `back-python/app/services/authorization_router.py`, `back-python/app/services/conversation_catalog.py`, `back-python/app/services/desktop_relay_router.py`, `back-python/app/services/router.py`, `back-python/app/services/runtime_authorization_router.py` |
| `app.services` | `core.database` | `back-python/app/services/admin_service.py`, `back-python/app/services/administration_lock.py`, `back-python/app/services/authorization.py`, `back-python/app/services/authorization_models.py`, `back-python/app/services/authorization_notifications.py`, `back-python/app/services/authorization_presentation.py`, `back-python/app/services/authorization_router.py`, `back-python/app/services/authorization_views.py`, `back-python/app/services/catalog_refresh_service.py`, `back-python/app/services/conversation_catalog.py`, `back-python/app/services/deletion.py`, `back-python/app/services/desktop_relay.py`, `back-python/app/services/desktop_relay_models.py`, `back-python/app/services/documentation_service.py`, `back-python/app/services/facade.py`, `back-python/app/services/mandatory_services.py`, `back-python/app/services/mcp_loader.py`, `back-python/app/services/models.py`, `back-python/app/services/resource_effects.py`, `back-python/app/services/runtime_authorization.py`, `back-python/app/services/runtime_authorization_router.py`, `back-python/app/services/runtime_permissions.py`, `back-python/app/services/service.py`, `back-python/app/services/tool_inventory.py`, `back-python/app/services/tool_search_service.py`, `back-python/app/services/work_mcp_receipts.py` |
| `app.services` | `core.dbadmin` | `back-python/app/services/capability_migration.py`, `back-python/app/services/dbadmin.py`, `back-python/app/services/mandatory_services.py`, `back-python/app/services/naming_migration.py`, `back-python/app/services/protocol_migration.py` |
| `app.services` | `core.failure_journal` | `back-python/app/services/mcp_loader.py` |
| `app.services` | `core.i18n` | `back-python/app/services/agent_registry.py`, `back-python/app/services/authorization_notifications.py`, `back-python/app/services/authorization_presentation.py`, `back-python/app/services/authorization_router.py`, `back-python/app/services/connection_diagnostics.py`, `back-python/app/services/connection_functions.py`, `back-python/app/services/mcp.py`, `back-python/app/services/mcp_diagnostics.py`, `back-python/app/services/mcp_loader.py`, `back-python/app/services/router.py`, `back-python/app/services/search_tool.py`, `back-python/app/services/service.py`, `back-python/app/services/skill_generation.py`, `back-python/app/services/tool_errors.py` |
| `app.services` | `core.params` | `back-python/app/services/builtin_merge.py`, `back-python/app/services/mandatory_services.py`, `back-python/app/services/mcp_loader.py` |
| `app.services` | `core.settings` | `back-python/app/services/router.py` |
| `app.services` | `core.user` | `back-python/app/services/authorization.py`, `back-python/app/services/authorization_notifications.py`, `back-python/app/services/authorization_presentation.py`, `back-python/app/services/authorization_router.py`, `back-python/app/services/conversation_catalog.py`, `back-python/app/services/desktop_relay_router.py`, `back-python/app/services/router.py`, `back-python/app/services/skill_generation.py` |
| `app.services` | `core.util` | `back-python/app/services/admin_candidates.py`, `back-python/app/services/admin_service.py`, `back-python/app/services/agent_registry.py`, `back-python/app/services/assertions.py`, `back-python/app/services/authorization.py`, `back-python/app/services/authorization_notifications.py`, `back-python/app/services/authorization_presentation.py`, `back-python/app/services/authorization_router.py`, `back-python/app/services/authorization_views.py`, `back-python/app/services/catalog.py`, `back-python/app/services/desktop_relay.py`, `back-python/app/services/mcp_authentication.py`, `back-python/app/services/rest_uploads.py`, `back-python/app/services/runtime_authorization.py`, `back-python/app/services/secrets.py`, `back-python/app/services/service.py`, `back-python/app/services/work_mcp_receipts.py` |
| `app.share` | `core.database` | `back-python/app/share/models.py`, `back-python/app/share/service.py` |
| `app.share` | `core.dbadmin` | `back-python/app/share/dbadmin.py` |
| `app.skill` | `app.agent` | `back-python/app/skill/dbadmin.py`, `back-python/app/skill/interface.py`, `back-python/app/skill/learning_service.py`, `back-python/app/skill/models.py`, `back-python/app/skill/ownership_recovery.py`, `back-python/app/skill/personal_catalogue.py`, `back-python/app/skill/router.py`, `back-python/app/skill/skill_service.py` |
| `app.skill` | `app.connection` | `back-python/app/skill/dbadmin.py` |
| `app.skill` | `app.services` | `back-python/app/skill/dbadmin.py`, `back-python/app/skill/interface.py`, `back-python/app/skill/mcp.py`, `back-python/app/skill/skill_service.py` |
| `app.skill` | `core.authorize` | `back-python/app/skill/router.py` |
| `app.skill` | `core.database` | `back-python/app/skill/interface.py`, `back-python/app/skill/learning_policy.py`, `back-python/app/skill/learning_service.py`, `back-python/app/skill/models.py`, `back-python/app/skill/personal_catalogue.py`, `back-python/app/skill/router.py`, `back-python/app/skill/skill_service.py` |
| `app.skill` | `core.dbadmin` | `back-python/app/skill/dbadmin.py`, `back-python/app/skill/learning_upgrade.py`, `back-python/app/skill/skill_service.py` |
| `app.skill` | `core.params` | `back-python/app/skill/dbadmin.py`, `back-python/app/skill/learning_policy.py` |
| `app.skill` | `core.user` | `back-python/app/skill/interface.py`, `back-python/app/skill/router.py` |
| `app.skill` | `core.util` | `back-python/app/skill/interface.py`, `back-python/app/skill/learning_service.py`, `back-python/app/skill/ownership_recovery.py`, `back-python/app/skill/projection.py`, `back-python/app/skill/skill_service.py` |
| `app.topic` | `app.agent` | `back-python/app/topic/evaluation.py`, `back-python/app/topic/router.py`, `back-python/app/topic/sequential_detection.py`, `back-python/app/topic/service.py` |
| `app.topic` | `app.connection` | `back-python/app/topic/resource_facade.py`, `back-python/app/topic/router.py`, `back-python/app/topic/service.py` |
| `app.topic` | `app.conversation` | `back-python/app/topic/service.py` |
| `app.topic` | `app.dataset` | `back-python/app/topic/router.py`, `back-python/app/topic/service.py` |
| `app.topic` | `app.document` | `back-python/app/topic/router.py`, `back-python/app/topic/service.py` |
| `app.topic` | `app.llm` | `back-python/app/topic/classifier.py`, `back-python/app/topic/evaluation.py`, `back-python/app/topic/runtime_detection.py`, `back-python/app/topic/sequential_detection.py`, `back-python/app/topic/service.py` |
| `app.topic` | `app.memory` | `back-python/app/topic/router.py`, `back-python/app/topic/service.py` |
| `app.topic` | `app.messenger` | `back-python/app/topic/service.py` |
| `app.topic` | `app.process` | `back-python/app/topic/service.py` |
| `app.topic` | `app.services` | `back-python/app/topic/mcp.py` |
| `app.topic` | `app.work` | `back-python/app/topic/service.py` |
| `app.topic` | `core.authorize` | `back-python/app/topic/router.py` |
| `app.topic` | `core.database` | `back-python/app/topic/models.py`, `back-python/app/topic/resource_facade.py`, `back-python/app/topic/resource_index.py`, `back-python/app/topic/router.py`, `back-python/app/topic/runtime_detection.py`, `back-python/app/topic/service.py` |
| `app.topic` | `core.i18n` | `back-python/app/topic/classifier.py`, `back-python/app/topic/service.py` |
| `app.topic` | `core.params` | `back-python/app/topic/classifier.py`, `back-python/app/topic/sequential_detection.py` |
| `app.topic` | `core.user` | `back-python/app/topic/router.py` |
| `app.topic` | `core.util` | `back-python/app/topic/service.py` |
| `app.util` | `core.params` | `back-python/app/util/search.py` |
| `app.voice` | `app.agent` | `back-python/app/voice/conversation_service.py`, `back-python/app/voice/engine.py`, `back-python/app/voice/events.py`, `back-python/app/voice/facade.py`, `back-python/app/voice/inspection_service.py`, `back-python/app/voice/mcp.py`, `back-python/app/voice/monitoring_service.py`, `back-python/app/voice/realtime_engine.py`, `back-python/app/voice/realtime_tools.py`, `back-python/app/voice/router.py` |
| `app.voice` | `app.connection` | `back-python/app/voice/conversation_service.py`, `back-python/app/voice/events.py`, `back-python/app/voice/facade.py`, `back-python/app/voice/mcp.py`, `back-python/app/voice/monitoring_service.py` |
| `app.voice` | `app.conversation` | `back-python/app/voice/conversation_service.py`, `back-python/app/voice/engine.py`, `back-python/app/voice/inspection_service.py`, `back-python/app/voice/management_service.py`, `back-python/app/voice/mcp.py`, `back-python/app/voice/monitoring_service.py`, `back-python/app/voice/realtime_engine.py`, `back-python/app/voice/realtime_tools.py` |
| `app.voice` | `app.llm` | `back-python/app/voice/engine.py`, `back-python/app/voice/facade.py`, `back-python/app/voice/inspection_service.py`, `back-python/app/voice/management_service.py`, `back-python/app/voice/monitoring_service.py`, `back-python/app/voice/realtime_engine.py`, `back-python/app/voice/realtime_tools.py` |
| `app.voice` | `app.memory` | `back-python/app/voice/realtime_tools.py`, `back-python/app/voice/session.py` |
| `app.voice` | `app.messenger` | `back-python/app/voice/conversation_service.py`, `back-python/app/voice/events.py`, `back-python/app/voice/facade.py`, `back-python/app/voice/mcp.py`, `back-python/app/voice/monitoring_service.py`, `back-python/app/voice/session.py` |
| `app.voice` | `app.process` | `back-python/app/voice/realtime_tools.py` |
| `app.voice` | `app.services` | `back-python/app/voice/conversation_service.py`, `back-python/app/voice/facade.py`, `back-python/app/voice/management_service.py`, `back-python/app/voice/mcp.py`, `back-python/app/voice/monitoring_service.py`, `back-python/app/voice/realtime_tools.py` |
| `app.voice` | `app.work` | `back-python/app/voice/mcp.py` |
| `app.voice` | `core.authorize` | `back-python/app/voice/router.py` |
| `app.voice` | `core.database` | `back-python/app/voice/conversation_service.py`, `back-python/app/voice/engine.py`, `back-python/app/voice/events.py`, `back-python/app/voice/facade.py`, `back-python/app/voice/inspection_service.py`, `back-python/app/voice/management_service.py`, `back-python/app/voice/models.py`, `back-python/app/voice/monitoring_service.py`, `back-python/app/voice/realtime_engine.py`, `back-python/app/voice/realtime_tools.py`, `back-python/app/voice/runtime_control.py`, `back-python/app/voice/session.py` |
| `app.voice` | `core.i18n` | `back-python/app/voice/call_manager.py`, `back-python/app/voice/engine.py`, `back-python/app/voice/mcp.py`, `back-python/app/voice/realtime_engine.py`, `back-python/app/voice/relay.py`, `back-python/app/voice/router.py` |
| `app.voice` | `core.params` | `back-python/app/voice/__init__.py`, `back-python/app/voice/audio_devices.py`, `back-python/app/voice/mcp.py` |
| `app.voice` | `core.scheduling` | `back-python/app/voice/__init__.py` |
| `app.voice` | `core.user` | `back-python/app/voice/events.py` |
| `app.voice` | `core.util` | `back-python/app/voice/audio.py`, `back-python/app/voice/conversation_service.py` |
| `app.webhook` | `app.agent` | `back-python/app/webhook/functions.py` |
| `app.webhook` | `app.connection` | `back-python/app/webhook/functions.py` |
| `app.webhook` | `app.services` | `back-python/app/webhook/functions.py` |
| `app.webhook` | `app.work` | `back-python/app/webhook/functions.py` |
| `app.webhook` | `core.database` | `back-python/app/webhook/functions.py` |
| `app.webhook` | `core.i18n` | `back-python/app/webhook/functions.py` |
| `app.work` | `app.agent` | `back-python/app/work/__init__.py`, `back-python/app/work/access.py`, `back-python/app/work/activity_snapshot.py`, `back-python/app/work/agent_adapter.py`, `back-python/app/work/amendment_service.py`, `back-python/app/work/budget.py`, `back-python/app/work/call_recovery.py`, `back-python/app/work/checkpoint_storage.py`, `back-python/app/work/collab.py`, `back-python/app/work/execution_scope.py`, `back-python/app/work/facade.py`, `back-python/app/work/live_checkpoint.py`, `back-python/app/work/mcp.py`, `back-python/app/work/models.py`, `back-python/app/work/operational_state.py`, `back-python/app/work/outcome.py`, `back-python/app/work/project.py`, `back-python/app/work/replacement.py`, `back-python/app/work/router.py`, `back-python/app/work/run_events.py`, `back-python/app/work/runner.py`, `back-python/app/work/scheduler.py`, `back-python/app/work/schemas.py`, `back-python/app/work/work_service.py`, `back-python/app/work/work_tracking.py`, `back-python/app/work/working_set.py` |
| `app.work` | `app.goal` | `back-python/app/work/models.py`, `back-python/app/work/router.py`, `back-python/app/work/work_service.py` |
| `app.work` | `app.llm` | `back-python/app/work/activity_snapshot.py`, `back-python/app/work/budget.py`, `back-python/app/work/cost_report.py`, `back-python/app/work/facade.py`, `back-python/app/work/mcp.py`, `back-python/app/work/scheduler.py`, `back-python/app/work/startup_timing.py`, `back-python/app/work/work_service.py` |
| `app.work` | `app.messenger` | `back-python/app/work/collab.py`, `back-python/app/work/facade.py`, `back-python/app/work/scheduler.py`, `back-python/app/work/work_service.py` |
| `app.work` | `app.services` | `back-python/app/work/access.py`, `back-python/app/work/agent_adapter.py`, `back-python/app/work/collab.py`, `back-python/app/work/file_links.py`, `back-python/app/work/mcp.py`, `back-python/app/work/work_tracking.py` |
| `app.work` | `core.authorize` | `back-python/app/work/router.py`, `back-python/app/work/run_events.py` |
| `app.work` | `core.database` | `back-python/app/work/active_lease.py`, `back-python/app/work/activity.py`, `back-python/app/work/activity_snapshot.py`, `back-python/app/work/agent_adapter.py`, `back-python/app/work/amendment_service.py`, `back-python/app/work/call_recovery.py`, `back-python/app/work/checkpoint_storage.py`, `back-python/app/work/collab.py`, `back-python/app/work/conversation.py`, `back-python/app/work/cost_report.py`, `back-python/app/work/execution_scope.py`, `back-python/app/work/facade.py`, `back-python/app/work/file_links.py`, `back-python/app/work/input_requests.py`, `back-python/app/work/live_checkpoint.py`, `back-python/app/work/mcp.py`, `back-python/app/work/models.py`, `back-python/app/work/outcome.py`, `back-python/app/work/progress.py`, `back-python/app/work/project.py`, `back-python/app/work/replacement.py`, `back-python/app/work/replacement_tree.py`, `back-python/app/work/resource_facade.py`, `back-python/app/work/router.py`, `back-python/app/work/run_events.py`, `back-python/app/work/scheduler.py`, `back-python/app/work/startup_timing.py`, `back-python/app/work/work_projection.py`, `back-python/app/work/work_service.py`, `back-python/app/work/work_tracking.py`, `back-python/app/work/working_set.py` |
| `app.work` | `core.dbadmin` | `back-python/app/work/dbadmin.py`, `back-python/app/work/html_migration.py` |
| `app.work` | `core.i18n` | `back-python/app/work/amendment_service.py`, `back-python/app/work/budget.py`, `back-python/app/work/call_recovery.py`, `back-python/app/work/collab.py`, `back-python/app/work/facade.py`, `back-python/app/work/mcp.py`, `back-python/app/work/replacement.py`, `back-python/app/work/router.py`, `back-python/app/work/scheduler.py`, `back-python/app/work/work_service.py` |
| `app.work` | `core.params` | `back-python/app/work/budget.py`, `back-python/app/work/collab.py`, `back-python/app/work/mcp.py`, `back-python/app/work/scheduler.py`, `back-python/app/work/settings_service.py` |
| `app.work` | `core.user` | `back-python/app/work/mcp.py`, `back-python/app/work/run_events.py`, `back-python/app/work/work_service.py` |
| `app.work` | `core.util` | `back-python/app/work/activity_snapshot.py`, `back-python/app/work/amendment_service.py`, `back-python/app/work/facade.py`, `back-python/app/work/html_migration.py`, `back-python/app/work/mcp.py`, `back-python/app/work/models.py`, `back-python/app/work/operational_state.py`, `back-python/app/work/router.py`, `back-python/app/work/schemas.py` |
| `bridge.affine` | `core.i18n` | `back-python/bridge/affine/client.py` |
| `bridge.affine` | `core.util` | `back-python/bridge/affine/client.py` |
| `bridge.anthropic` | `app.llm` | `back-python/bridge/anthropic/__init__.py`, `back-python/bridge/anthropic/parameters.py`, `back-python/bridge/anthropic/resources.py` |
| `bridge.azure_speech` | `app.llm` | `back-python/bridge/azure_speech/__init__.py`, `back-python/bridge/azure_speech/resources.py`, `back-python/bridge/azure_speech/speech.py` |
| `bridge.azure_speech` | `core.util` | `back-python/bridge/azure_speech/resources.py`, `back-python/bridge/azure_speech/speech.py` |
| `bridge.byteplus` | `app.llm` | `back-python/bridge/byteplus/__init__.py`, `back-python/bridge/byteplus/media.py` |
| `bridge.byteplus` | `core.util` | `back-python/bridge/byteplus/media.py` |
| `bridge.calendar` | `app.calendar` | `back-python/bridge/calendar/__init__.py`, `back-python/bridge/calendar/caldav.py`, `back-python/bridge/calendar/providers.py`, `back-python/bridge/calendar/rest.py`, `back-python/bridge/calendar/transport.py` |
| `bridge.calendar` | `app.file_share` | `back-python/bridge/calendar/transport.py` |
| `bridge.cerebras` | `app.llm` | `back-python/bridge/cerebras/__init__.py` |
| `bridge.code_server` | `app.agent` | `back-python/bridge/code_server/adapter.py` |
| `bridge.code_server` | `app.code` | `back-python/bridge/code_server/__init__.py`, `back-python/bridge/code_server/adapter.py`, `back-python/bridge/code_server/deployment.py`, `back-python/bridge/code_server/native.py` |
| `bridge.code_server` | `app.console` | `back-python/bridge/code_server/__init__.py`, `back-python/bridge/code_server/adapter.py`, `back-python/bridge/code_server/deployment.py`, `back-python/bridge/code_server/native.py` |
| `bridge.code_server` | `app.file_share` | `back-python/bridge/code_server/__init__.py` |
| `bridge.code_server` | `core.database` | `back-python/bridge/code_server/adapter.py`, `back-python/bridge/code_server/deployment.py` |
| `bridge.code_server` | `core.i18n` | `back-python/bridge/code_server/deployment.py` |
| `bridge.code_server` | `core.update_diagnostics` | `back-python/bridge/code_server/deployment.py`, `back-python/bridge/code_server/native.py` |
| `bridge.cohere` | `app.llm` | `back-python/bridge/cohere/__init__.py` |
| `bridge.deepseek` | `app.llm` | `back-python/bridge/deepseek/__init__.py`, `back-python/bridge/deepseek/parameters.py`, `back-python/bridge/deepseek/quota.py` |
| `bridge.deepseek` | `core.util` | `back-python/bridge/deepseek/quota.py` |
| `bridge.elevenlabs` | `app.llm` | `back-python/bridge/elevenlabs/__init__.py`, `back-python/bridge/elevenlabs/multimedia.py`, `back-python/bridge/elevenlabs/quota.py`, `back-python/bridge/elevenlabs/resources.py`, `back-python/bridge/elevenlabs/speech.py`, `back-python/bridge/elevenlabs/transcription.py` |
| `bridge.elevenlabs` | `core.util` | `back-python/bridge/elevenlabs/resources.py`, `back-python/bridge/elevenlabs/speech.py`, `back-python/bridge/elevenlabs/transcription.py` |
| `bridge.fireworks` | `app.llm` | `back-python/bridge/fireworks/__init__.py`, `back-python/bridge/fireworks/image.py` |
| `bridge.google` | `app.llm` | `back-python/bridge/google/__init__.py`, `back-python/bridge/google/image.py`, `back-python/bridge/google/parameters.py`, `back-python/bridge/google/resources.py`, `back-python/bridge/google/speech.py` |
| `bridge.google` | `core.util` | `back-python/bridge/google/image.py`, `back-python/bridge/google/resources.py`, `back-python/bridge/google/speech.py` |
| `bridge.groq` | `app.llm` | `back-python/bridge/groq/__init__.py`, `back-python/bridge/groq/parameters.py` |
| `bridge.huggingface` | `app.llm` | `back-python/bridge/huggingface/__init__.py`, `back-python/bridge/huggingface/inference.py`, `back-python/bridge/huggingface/resources.py` |
| `bridge.huggingface` | `core.util` | `back-python/bridge/huggingface/inference.py`, `back-python/bridge/huggingface/resources.py` |
| `bridge.mail` | `app.agent` | `back-python/bridge/mail/approvals.py`, `back-python/bridge/mail/browser_service.py`, `back-python/bridge/mail/connection_service.py`, `back-python/bridge/mail/dbadmin.py`, `back-python/bridge/mail/router.py`, `back-python/bridge/mail/service.py` |
| `bridge.mail` | `app.connection` | `back-python/bridge/mail/connection_service.py`, `back-python/bridge/mail/dbadmin.py`, `back-python/bridge/mail/inbound.py`, `back-python/bridge/mail/messenger.py`, `back-python/bridge/mail/router.py`, `back-python/bridge/mail/search_index.py`, `back-python/bridge/mail/service.py` |
| `bridge.mail` | `app.contact` | `back-python/bridge/mail/inbound.py` |
| `bridge.mail` | `app.file_share` | `back-python/bridge/mail/__init__.py`, `back-python/bridge/mail/file_transport.py`, `back-python/bridge/mail/search_index.py`, `back-python/bridge/mail/service.py` |
| `bridge.mail` | `app.messenger` | `back-python/bridge/mail/__init__.py`, `back-python/bridge/mail/approvals.py`, `back-python/bridge/mail/inbound.py`, `back-python/bridge/mail/messenger.py`, `back-python/bridge/mail/service.py` |
| `bridge.mail` | `app.services` | `back-python/bridge/mail/__init__.py`, `back-python/bridge/mail/browser_service.py`, `back-python/bridge/mail/connection_service.py`, `back-python/bridge/mail/contracts.py`, `back-python/bridge/mail/dbadmin.py`, `back-python/bridge/mail/file_transport.py`, `back-python/bridge/mail/inbound.py`, `back-python/bridge/mail/mcp.py`, `back-python/bridge/mail/router.py`, `back-python/bridge/mail/search_index.py`, `back-python/bridge/mail/service.py` |
| `bridge.mail` | `core.authorize` | `back-python/bridge/mail/approvals.py`, `back-python/bridge/mail/assertions.py`, `back-python/bridge/mail/browser_service.py`, `back-python/bridge/mail/router.py` |
| `bridge.mail` | `core.database` | `back-python/bridge/mail/approvals.py`, `back-python/bridge/mail/browser_service.py`, `back-python/bridge/mail/inbound.py`, `back-python/bridge/mail/messenger.py`, `back-python/bridge/mail/models.py`, `back-python/bridge/mail/router.py`, `back-python/bridge/mail/search_index.py`, `back-python/bridge/mail/service.py` |
| `bridge.mail` | `core.dbadmin` | `back-python/bridge/mail/dbadmin.py` |
| `bridge.mail` | `core.i18n` | `back-python/bridge/mail/approvals.py`, `back-python/bridge/mail/messenger.py` |
| `bridge.mail` | `core.user` | `back-python/bridge/mail/approvals.py`, `back-python/bridge/mail/browser_service.py`, `back-python/bridge/mail/connection_service.py`, `back-python/bridge/mail/router.py`, `back-python/bridge/mail/search_index.py`, `back-python/bridge/mail/service.py` |
| `bridge.mail` | `core.util` | `back-python/bridge/mail/browser_service.py`, `back-python/bridge/mail/file_transport.py`, `back-python/bridge/mail/service.py` |
| `bridge.mammouth` | `app.llm` | `back-python/bridge/mammouth/__init__.py`, `back-python/bridge/mammouth/image.py`, `back-python/bridge/mammouth/multimedia.py`, `back-python/bridge/mammouth/protocol.py`, `back-python/bridge/mammouth/quota.py`, `back-python/bridge/mammouth/resources.py` |
| `bridge.mammouth` | `core.util` | `back-python/bridge/mammouth/image.py`, `back-python/bridge/mammouth/multimedia.py`, `back-python/bridge/mammouth/quota.py`, `back-python/bridge/mammouth/resources.py` |
| `bridge.matrix` | `app.agent` | `back-python/bridge/matrix/voice_listener.py` |
| `bridge.matrix` | `app.connection` | `back-python/bridge/matrix/client.py`, `back-python/bridge/matrix/voice_listener.py`, `back-python/bridge/matrix/voice_provider.py` |
| `bridge.matrix` | `app.messenger` | `back-python/bridge/matrix/__init__.py`, `back-python/bridge/matrix/client.py`, `back-python/bridge/matrix/messenger.py`, `back-python/bridge/matrix/voice_listener.py`, `back-python/bridge/matrix/voice_provider.py` |
| `bridge.matrix` | `app.services` | `back-python/bridge/matrix/voice_provider.py` |
| `bridge.matrix` | `app.voice` | `back-python/bridge/matrix/__init__.py`, `back-python/bridge/matrix/call.py`, `back-python/bridge/matrix/voice_listener.py`, `back-python/bridge/matrix/voice_provider.py` |
| `bridge.matrix` | `core.database` | `back-python/bridge/matrix/voice_listener.py` |
| `bridge.matrix` | `core.i18n` | `back-python/bridge/matrix/client.py`, `back-python/bridge/matrix/messenger.py` |
| `bridge.matrix` | `core.params` | `back-python/bridge/matrix/client.py`, `back-python/bridge/matrix/messenger.py`, `back-python/bridge/matrix/voice_listener.py` |
| `bridge.matrix` | `core.settings` | `back-python/bridge/matrix/client.py` |
| `bridge.matrix` | `core.util` | `back-python/bridge/matrix/call.py`, `back-python/bridge/matrix/client.py`, `back-python/bridge/matrix/messenger.py`, `back-python/bridge/matrix/voice_listener.py` |
| `bridge.mistral` | `app.llm` | `back-python/bridge/mistral/__init__.py` |
| `bridge.models_dev` | `app.llm` | `back-python/bridge/models_dev/__init__.py`, `back-python/bridge/models_dev/service.py` |
| `bridge.models_dev` | `core.util` | `back-python/bridge/models_dev/service.py` |
| `bridge.n8n` | `app.process` | `back-python/bridge/n8n/__init__.py`, `back-python/bridge/n8n/engine.py`, `back-python/bridge/n8n/errors.py` |
| `bridge.n8n` | `core.authorize` | `back-python/bridge/n8n/router.py` |
| `bridge.n8n` | `core.i18n` | `back-python/bridge/n8n/client.py`, `back-python/bridge/n8n/engine.py` |
| `bridge.n8n` | `core.params` | `back-python/bridge/n8n/configuration.py`, `back-python/bridge/n8n/engine.py` |
| `bridge.nextcloud` | `app.agent` | `back-python/bridge/nextcloud/call_listener.py` |
| `bridge.nextcloud` | `app.connection` | `back-python/bridge/nextcloud/call_listener.py`, `back-python/bridge/nextcloud/voice_provider.py` |
| `bridge.nextcloud` | `app.file_share` | `back-python/bridge/nextcloud/__init__.py`, `back-python/bridge/nextcloud/file_share.py` |
| `bridge.nextcloud` | `app.messenger` | `back-python/bridge/nextcloud/__init__.py`, `back-python/bridge/nextcloud/call_listener.py`, `back-python/bridge/nextcloud/client.py`, `back-python/bridge/nextcloud/credentials.py`, `back-python/bridge/nextcloud/messenger.py`, `back-python/bridge/nextcloud/voice_provider.py` |
| `bridge.nextcloud` | `app.services` | `back-python/bridge/nextcloud/voice_provider.py` |
| `bridge.nextcloud` | `app.voice` | `back-python/bridge/nextcloud/__init__.py`, `back-python/bridge/nextcloud/call.py`, `back-python/bridge/nextcloud/call_listener.py`, `back-python/bridge/nextcloud/voice_provider.py` |
| `bridge.nextcloud` | `core.database` | `back-python/bridge/nextcloud/call_listener.py` |
| `bridge.nextcloud` | `core.i18n` | `back-python/bridge/nextcloud/call.py`, `back-python/bridge/nextcloud/client.py`, `back-python/bridge/nextcloud/credentials.py`, `back-python/bridge/nextcloud/file_share.py`, `back-python/bridge/nextcloud/messenger.py`, `back-python/bridge/nextcloud/signaling.py`, `back-python/bridge/nextcloud/voice_provider.py` |
| `bridge.nextcloud` | `core.params` | `back-python/bridge/nextcloud/call.py`, `back-python/bridge/nextcloud/call_listener.py`, `back-python/bridge/nextcloud/messenger.py` |
| `bridge.nextcloud` | `core.util` | `back-python/bridge/nextcloud/call.py`, `back-python/bridge/nextcloud/call_listener.py`, `back-python/bridge/nextcloud/client.py`, `back-python/bridge/nextcloud/file_share.py`, `back-python/bridge/nextcloud/messenger.py`, `back-python/bridge/nextcloud/signaling.py` |
| `bridge.nvidia` | `app.llm` | `back-python/bridge/nvidia/__init__.py` |
| `bridge.ollama` | `app.llm` | `back-python/bridge/ollama/__init__.py`, `back-python/bridge/ollama/services.py` |
| `bridge.ollama` | `core.i18n` | `back-python/bridge/ollama/services.py` |
| `bridge.ollama` | `core.util` | `back-python/bridge/ollama/services.py` |
| `bridge.one_bot` | `app.connection` | `back-python/bridge/one_bot/messenger.py`, `back-python/bridge/one_bot/router.py` |
| `bridge.one_bot` | `app.messenger` | `back-python/bridge/one_bot/__init__.py`, `back-python/bridge/one_bot/client.py`, `back-python/bridge/one_bot/coexist.py`, `back-python/bridge/one_bot/messenger.py`, `back-python/bridge/one_bot/router.py` |
| `bridge.one_bot` | `core.database` | `back-python/bridge/one_bot/coexist.py`, `back-python/bridge/one_bot/router.py` |
| `bridge.one_bot` | `core.i18n` | `back-python/bridge/one_bot/client.py`, `back-python/bridge/one_bot/messenger.py` |
| `bridge.one_bot` | `core.util` | `back-python/bridge/one_bot/client.py`, `back-python/bridge/one_bot/messenger.py`, `back-python/bridge/one_bot/router.py` |
| `bridge.openai` | `app.llm` | `back-python/bridge/openai/__init__.py`, `back-python/bridge/openai/codex.py`, `back-python/bridge/openai/codex_oauth.py`, `back-python/bridge/openai/codex_quota.py`, `back-python/bridge/openai/image.py`, `back-python/bridge/openai/parameters.py`, `back-python/bridge/openai/realtime.py`, `back-python/bridge/openai/resources.py`, `back-python/bridge/openai/transcription.py` |
| `bridge.openai` | `core.database` | `back-python/bridge/openai/codex_oauth.py` |
| `bridge.openai` | `core.i18n` | `back-python/bridge/openai/codex_oauth.py`, `back-python/bridge/openai/codex_quota.py` |
| `bridge.openai` | `core.user` | `back-python/bridge/openai/codex_oauth.py` |
| `bridge.openai` | `core.util` | `back-python/bridge/openai/codex_models.py`, `back-python/bridge/openai/codex_oauth.py`, `back-python/bridge/openai/codex_quota.py`, `back-python/bridge/openai/codex_responses.py`, `back-python/bridge/openai/image.py`, `back-python/bridge/openai/realtime.py` |
| `bridge.openrouter` | `app.llm` | `back-python/bridge/openrouter/__init__.py`, `back-python/bridge/openrouter/decisions.py`, `back-python/bridge/openrouter/image.py`, `back-python/bridge/openrouter/multimedia.py`, `back-python/bridge/openrouter/quota.py`, `back-python/bridge/openrouter/resources.py`, `back-python/bridge/openrouter/transcription.py` |
| `bridge.openrouter` | `core.i18n` | `back-python/bridge/openrouter/resources.py` |
| `bridge.openrouter` | `core.util` | `back-python/bridge/openrouter/decisions.py`, `back-python/bridge/openrouter/image.py`, `back-python/bridge/openrouter/multimedia.py`, `back-python/bridge/openrouter/quota.py`, `back-python/bridge/openrouter/resources.py`, `back-python/bridge/openrouter/transcription.py`, `back-python/bridge/openrouter/usage.py` |
| `bridge.perplexity` | `app.llm` | `back-python/bridge/perplexity/__init__.py` |
| `bridge.samba` | `app.file_share` | `back-python/bridge/samba/__init__.py`, `back-python/bridge/samba/file_share.py` |
| `bridge.samba` | `core.util` | `back-python/bridge/samba/file_share.py` |
| `bridge.sunoapi` | `app.llm` | `back-python/bridge/sunoapi/__init__.py`, `back-python/bridge/sunoapi/media.py`, `back-python/bridge/sunoapi/quota.py` |
| `bridge.sunoapi` | `core.i18n` | `back-python/bridge/sunoapi/quota.py` |
| `bridge.sunoapi` | `core.util` | `back-python/bridge/sunoapi/media.py` |
| `bridge.telegram` | `app.messenger` | `back-python/bridge/telegram/__init__.py`, `back-python/bridge/telegram/client.py`, `back-python/bridge/telegram/messenger.py` |
| `bridge.telegram` | `core.params` | `back-python/bridge/telegram/messenger.py` |
| `bridge.telegram` | `core.util` | `back-python/bridge/telegram/client.py`, `back-python/bridge/telegram/messenger.py` |
| `bridge.together` | `app.llm` | `back-python/bridge/together/__init__.py` |
| `bridge.whatsapp` | `app.connection` | `back-python/bridge/whatsapp/router.py` |
| `bridge.whatsapp` | `app.messenger` | `back-python/bridge/whatsapp/__init__.py`, `back-python/bridge/whatsapp/client.py`, `back-python/bridge/whatsapp/messenger.py`, `back-python/bridge/whatsapp/router.py` |
| `bridge.whatsapp` | `app.services` | `back-python/bridge/whatsapp/router.py` |
| `bridge.whatsapp` | `core.authorize` | `back-python/bridge/whatsapp/router.py` |
| `bridge.whatsapp` | `core.params` | `back-python/bridge/whatsapp/messenger.py`, `back-python/bridge/whatsapp/router.py` |
| `bridge.whatsapp` | `core.util` | `back-python/bridge/whatsapp/client.py`, `back-python/bridge/whatsapp/messenger.py`, `back-python/bridge/whatsapp/router.py` |
| `bridge.xai` | `app.llm` | `back-python/bridge/xai/__init__.py`, `back-python/bridge/xai/parameters.py`, `back-python/bridge/xai/responses.py` |
| `core.api` | `core.authorize` | `back-python/core/api.py` |
| `core.api` | `core.database` | `back-python/core/api.py` |
| `core.api` | `core.logging` | `back-python/core/api.py` |
| `core.api` | `core.observability` | `back-python/core/api.py` |
| `core.api` | `core.rate_limit` | `back-python/core/api.py` |
| `core.api` | `core.user` | `back-python/core/api.py` |
| `core.api` | `core.util` | `back-python/core/api.py` |
| `core.authorize` | `core.database` | `back-python/core/authorize/admin_guard.py`, `back-python/core/authorize/assignment_service.py`, `back-python/core/authorize/guard_provider.py`, `back-python/core/authorize/model_scanner.py`, `back-python/core/authorize/models.py`, `back-python/core/authorize/router.py` |
| `core.authorize` | `core.dbadmin` | `back-python/core/authorize/dbadmin.py`, `back-python/core/authorize/default_lists.py`, `back-python/core/authorize/domain_projection.py`, `back-python/core/authorize/functional_projection.py` |
| `core.authorize` | `core.i18n` | `back-python/core/authorize/admin_guard.py`, `back-python/core/authorize/assignment_service.py`, `back-python/core/authorize/guard_provider.py`, `back-python/core/authorize/router.py` |
| `core.authorize` | `core.params` | `back-python/core/authorize/functional_projection.py`, `back-python/core/authorize/privilege_service.py` |
| `core.authorize` | `core.user` | `back-python/core/authorize/admin_guard.py`, `back-python/core/authorize/assertions.py`, `back-python/core/authorize/assignment_service.py`, `back-python/core/authorize/authorize_service.py`, `back-python/core/authorize/guard_provider.py`, `back-python/core/authorize/logic.py`, `back-python/core/authorize/models.py`, `back-python/core/authorize/router.py`, `back-python/core/authorize/schemas.py` |
| `core.database` | `core.user` | `back-python/core/database/history.py` |
| `core.database` | `core.util` | `back-python/core/database/vector.py` |
| `core.dbadmin` | `core.database` | `back-python/core/dbadmin/models.py` |
| `core.document` | `core.preview` | `back-python/core/document/pdf_export.py` |
| `core.document` | `core.util` | `back-python/core/document/pdf_export.py`, `back-python/core/document/pdf_page.py` |
| `core.i18n` | `core.params` | `back-python/core/i18n/i18n_service.py` |
| `core.i18n` | `core.user` | `back-python/core/i18n/i18n_service.py` |
| `core.logging` | `core.i18n` | `back-python/core/logging.py` |
| `core.logging` | `core.secrets` | `back-python/core/logging.py` |
| `core.observability` | `core.database` | `back-python/core/observability.py` |
| `core.observability` | `core.params` | `back-python/core/observability.py` |
| `core.observability` | `core.util` | `back-python/core/observability.py` |
| `core.params` | `core.authorize` | `back-python/core/params/router.py` |
| `core.params` | `core.database` | `back-python/core/params/internal_secrets.py`, `back-python/core/params/models.py`, `back-python/core/params/params_service.py`, `back-python/core/params/router.py` |
| `core.params` | `core.dbadmin` | `back-python/core/params/dbadmin.py` |
| `core.params` | `core.i18n` | `back-python/core/params/router.py` |
| `core.params` | `core.secrets` | `back-python/core/params/internal_secrets.py`, `back-python/core/params/params_service.py` |
| `core.params` | `core.settings` | `back-python/core/params/runtime_settings.py` |
| `core.params` | `core.user` | `back-python/core/params/router.py` |
| `core.params` | `core.util` | `back-python/core/params/dbadmin.py`, `back-python/core/params/params_service.py` |
| `core.preview` | `core.secrets` | `back-python/core/preview/model3d.py`, `back-python/core/preview/pdf.py`, `back-python/core/preview/svg.py` |
| `core.preview` | `core.settings` | `back-python/core/preview/model3d.py`, `back-python/core/preview/pdf.py`, `back-python/core/preview/svg.py`, `back-python/core/preview/thumbnails.py` |
| `core.preview` | `core.user` | `back-python/core/preview/web.py` |
| `core.preview` | `core.util` | `back-python/core/preview/model3d.py`, `back-python/core/preview/pdf.py`, `back-python/core/preview/svg.py` |
| `core.rate_limit` | `core.params` | `back-python/core/rate_limit.py` |
| `core.storage` | `core.database` | `back-python/core/storage/derivatives.py`, `back-python/core/storage/lifecycle.py`, `back-python/core/storage/models.py`, `back-python/core/storage/names.py`, `back-python/core/storage/registry.py` |
| `core.storage` | `core.dbadmin` | `back-python/core/storage/dbadmin.py` |
| `core.storage` | `core.params` | `back-python/core/storage/resources.py` |
| `core.storage` | `core.settings` | `back-python/core/storage/disk.py`, `back-python/core/storage/identity.py`, `back-python/core/storage/migration.py` |
| `core.storage` | `core.user` | `back-python/core/storage/registry.py` |
| `core.storage` | `core.util` | `back-python/core/storage/derivatives.py`, `back-python/core/storage/identity.py`, `back-python/core/storage/lifecycle.py`, `back-python/core/storage/migration.py`, `back-python/core/storage/registry.py`, `back-python/core/storage/resources.py` |
| `core.team` | `core.authorize` | `back-python/core/team/router.py`, `back-python/core/team/service.py` |
| `core.team` | `core.database` | `back-python/core/team/__init__.py`, `back-python/core/team/models.py`, `back-python/core/team/router.py`, `back-python/core/team/service.py` |
| `core.team` | `core.user` | `back-python/core/team/router.py`, `back-python/core/team/service.py` |
| `core.user` | `core.authorize` | `back-python/core/user/authContextMiddleware.py`, `back-python/core/user/auth_service.py`, `back-python/core/user/router.py`, `back-python/core/user/user_service.py` |
| `core.user` | `core.database` | `back-python/core/user/auth_service.py`, `back-python/core/user/help_service.py`, `back-python/core/user/invitation_service.py`, `back-python/core/user/mfa_service.py`, `back-python/core/user/models.py`, `back-python/core/user/refresh_session_service.py`, `back-python/core/user/router.py`, `back-python/core/user/token_service.py`, `back-python/core/user/user_service.py` |
| `core.user` | `core.i18n` | `back-python/core/user/auth_service.py`, `back-python/core/user/dependencies.py`, `back-python/core/user/invitation_service.py`, `back-python/core/user/platform_mail.py`, `back-python/core/user/router.py`, `back-python/core/user/user_service.py` |
| `core.user` | `core.params` | `back-python/core/user/platform_mail.py`, `back-python/core/user/user_service.py` |
| `core.user` | `core.rate_limit` | `back-python/core/user/router.py` |
| `core.user` | `core.secrets` | `back-python/core/user/authContextMiddleware.py`, `back-python/core/user/auth_service.py`, `back-python/core/user/mfa_service.py`, `back-python/core/user/refresh_session_service.py`, `back-python/core/user/router.py` |
| `core.user` | `core.team` | `back-python/core/user/user_service.py` |
| `core.user` | `core.util` | `back-python/core/user/mfa_service.py`, `back-python/core/user/models.py`, `back-python/core/user/token_service.py` |

## Dépendances frontend inter-modules

| Source | Cible | Fichiers |
|---|---|---|
| `app/agent` | `core/api` | `front/app/agent/components/AgentAvatar.vue`, `front/app/agent/components/AgentSelect.vue`, `front/app/agent/composables/useAgentMcp.ts`, `front/app/agent/services/agentDialogueService.ts`, `front/app/agent/services/agentSelectionService.ts`, `front/app/agent/services/agentService.ts`, `front/app/agent/services/mcpTokenService.ts`, `front/app/agent/services/teamService.ts`, `front/app/agent/stores/agentStore.ts` |
| `app/agent` | `core/authorize` | `front/app/agent/components/AgentTitlesPanel.vue`, `front/app/agent/navigation.ts` |
| `app/agent` | `core/navigation` | `front/app/agent/navigation.ts` |
| `app/agent` | `core/team` | `front/app/agent/components/TeamAgentMembers.vue`, `front/app/agent/stores/agentStore.ts`, `front/app/agent/team.ts` |
| `app/agent` | `core/util` | `front/app/agent/components/AgentAvatar.vue`, `front/app/agent/components/AgentCard.vue`, `front/app/agent/components/AgentMcpPanel.vue`, `front/app/agent/components/AgentTitlesPanel.vue`, `front/app/agent/components/AvatarGenerationDialog.vue`, `front/app/agent/composables/useAgentMcp.ts`, `front/app/agent/index.ts`, `front/app/agent/richContent.ts`, `front/app/agent/services/agentDialogueService.ts`, `front/app/agent/services/agentOptionGroups.ts`, `front/app/agent/services/agentService.ts`, `front/app/agent/services/teamService.ts`, `front/app/agent/stores/agentStore.ts` |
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
| `app/calendar` | `core/api` | `front/app/calendar/components/CalendarEventEditor.vue`, `front/app/calendar/components/CalendarEventPanel.vue`, `front/app/calendar/components/CalendarEventWorkItems.vue`, `front/app/calendar/components/CalendarResourceDialog.vue`, `front/app/calendar/components/CalendarSettings.vue`, `front/app/calendar/components/CalendarSyncMonitor.vue`, `front/app/calendar/components/CalendarWorkspace.vue`, `front/app/calendar/services/calendarService.ts`, `front/app/calendar/stores/calendarCatalogueStore.ts` |
| `app/calendar` | `core/authorize` | `front/app/calendar/components/CalendarEventEditor.vue`, `front/app/calendar/components/CalendarEventWorkItems.vue`, `front/app/calendar/components/CalendarSettings.vue`, `front/app/calendar/components/CalendarWorkspace.vue`, `front/app/calendar/navigation.ts` |
| `app/calendar` | `core/navigation` | `front/app/calendar/navigation.ts` |
| `app/calendar` | `core/user` | `front/app/calendar/components/CalendarWorkspace.vue` |
| `app/calendar` | `core/util` | `front/app/calendar/calendarDates.ts`, `front/app/calendar/components/CalendarBoard.vue`, `front/app/calendar/components/CalendarColorSelect.vue`, `front/app/calendar/components/CalendarConfirmDialog.vue`, `front/app/calendar/components/CalendarEventChip.vue`, `front/app/calendar/components/CalendarEventEditor.vue`, `front/app/calendar/components/CalendarEventPanel.vue`, `front/app/calendar/components/CalendarEventWorkItems.vue`, `front/app/calendar/components/CalendarResourceDialog.vue`, `front/app/calendar/components/CalendarRowMenu.vue`, `front/app/calendar/components/CalendarSettings.vue`, `front/app/calendar/components/CalendarWorkspace.vue`, `front/app/calendar/presentation.ts`, `front/app/calendar/richContent.ts`, `front/app/calendar/stores/calendarCatalogueStore.ts` |
| `app/chat` | `app/agent` | `front/app/chat/components/RoomCreateDialog.vue`, `front/app/chat/components/RoomList.vue`, `front/app/chat/services/chatService.ts`, `front/app/chat/types.ts` |
| `app/chat` | `app/conversation` | `front/app/chat/components/AgentExecutionTrace.vue` |
| `app/chat` | `app/file_share` | `front/app/chat/components/Composer.vue` |
| `app/chat` | `app/project` | `front/app/chat/components/Composer.vue`, `front/app/chat/components/MessageResourcePreviews.vue` |
| `app/chat` | `app/topic` | `front/app/chat/components/AgentWorkItemsPanel.vue`, `front/app/chat/components/Composer.vue`, `front/app/chat/components/MessageTimeline.vue`, `front/app/chat/components/RoomCreateDialog.vue`, `front/app/chat/components/RoomPreferencesDialog.vue` |
| `app/chat` | `app/work` | `front/app/chat/components/AgentExecutionTrace.vue`, `front/app/chat/components/AgentWorkItemsPanel.vue`, `front/app/chat/components/CompactWorkOperations.vue`, `front/app/chat/liveState.ts`, `front/app/chat/runtimeState.ts`, `front/app/chat/types.ts`, `front/app/chat/useChatHomeActivity.ts` |
| `app/chat` | `core/api` | `front/app/chat/availability.ts`, `front/app/chat/code/services/codeService.ts`, `front/app/chat/components/AgentExecutionTrace.vue`, `front/app/chat/components/AgentWorkItemsPanel.vue`, `front/app/chat/components/ChatIdentityMappings.vue`, `front/app/chat/components/ChatNotificationBootstrap.vue`, `front/app/chat/components/ConversationDocumentsPanel.vue`, `front/app/chat/components/ConversationProcessesPanel.vue`, `front/app/chat/components/EmbeddedConversationPanel.vue`, `front/app/chat/components/MessageResourcePreviews.vue`, `front/app/chat/components/MessageTimeline.vue`, `front/app/chat/pages/index.vue`, `front/app/chat/services/chatService.ts`, `front/app/chat/stores/chat.ts`, `front/app/chat/stores/inbox.ts`, `front/app/chat/useChatAvatar.ts`, `front/app/chat/useChatHomeActivity.ts`, `front/app/chat/useComposerDraft.ts` |
| `app/chat` | `core/authorize` | `front/app/chat/availability.ts`, `front/app/chat/code/components/CodeWorkspaceDialog.vue`, `front/app/chat/components/AgentExecutionTrace.vue`, `front/app/chat/components/AgentWorkItemsPanel.vue`, `front/app/chat/components/ChatNotificationBootstrap.vue`, `front/app/chat/components/Composer.vue`, `front/app/chat/components/EmbeddedConversationPanel.vue`, `front/app/chat/components/MessageResourcePreviews.vue`, `front/app/chat/navigation.ts`, `front/app/chat/pages/index.vue`, `front/app/chat/stores/chat.ts` |
| `app/chat` | `core/navigation` | `front/app/chat/navigation.ts`, `front/app/chat/pages/index.vue` |
| `app/chat` | `core/params` | `front/app/chat/settings.ts` |
| `app/chat` | `core/user` | `front/app/chat/code/components/CodeEditorHost.vue`, `front/app/chat/components/ChatProfilePreferences.vue`, `front/app/chat/components/MessageResourcePreviews.vue`, `front/app/chat/components/RoomList.vue`, `front/app/chat/useComposerDraft.ts` |
| `app/chat` | `core/util` | `front/app/chat/code/components/CodeWorkspaceDialog.vue`, `front/app/chat/code/components/CodeWorkspacePane.vue`, `front/app/chat/code/components/RepositoryBrowser.vue`, `front/app/chat/components/AgentWorkItemsPanel.vue`, `front/app/chat/components/ChatDocumentPane.vue`, `front/app/chat/components/ChatDocumentSearchDialog.vue`, `front/app/chat/components/ChatExecutionDetails.vue`, `front/app/chat/components/Composer.vue`, `front/app/chat/components/ConversationDocumentDialog.vue`, `front/app/chat/components/ConversationDocumentsPanel.vue`, `front/app/chat/components/ConversationProcessDialog.vue`, `front/app/chat/components/ConversationProcessesPanel.vue`, `front/app/chat/components/EmbeddedConversationPanel.vue`, `front/app/chat/components/InteractionChoice.vue`, `front/app/chat/components/InternalParticipantAvatar.vue`, `front/app/chat/components/MarkdownAttachmentPreview.vue`, `front/app/chat/components/MessageResourcePreviews.vue`, `front/app/chat/components/MessageTimeline.vue`, `front/app/chat/components/RoomCreateDialog.vue`, `front/app/chat/components/RoomList.vue`, `front/app/chat/components/RoomPreferencesDialog.vue`, `front/app/chat/components/SafeMessageContent.vue`, `front/app/chat/conversationPanel.ts`, `front/app/chat/pages/index.vue`, `front/app/chat/richContent.ts`, `front/app/chat/services/chatService.ts`, `front/app/chat/stores/chat.ts`, `front/app/chat/useChatAvatar.ts` |
| `app/chat` | `core/websocket` | `front/app/chat/components/AgentExecutionTrace.vue`, `front/app/chat/components/AgentWorkItemsPanel.vue`, `front/app/chat/components/ConversationDocumentsPanel.vue`, `front/app/chat/components/ConversationProcessesPanel.vue`, `front/app/chat/components/EmbeddedConversationPanel.vue`, `front/app/chat/pages/index.vue`, `front/app/chat/stores/chat.ts`, `front/app/chat/stores/inbox.ts`, `front/app/chat/useChatHomeActivity.ts`, `front/app/chat/useDeepConversation.ts`, `front/app/chat/useMessagePreviewFreshness.ts` |
| `app/connection` | `app/agent` | `front/app/connection/components/ActionAuthorizations.vue`, `front/app/connection/components/AuthorizationManager.vue`, `front/app/connection/components/ConnectionForm.vue`, `front/app/connection/components/ConnectionList.vue`, `front/app/connection/components/MailInboundJournal.vue`, `front/app/connection/components/RuntimePermissions.vue`, `front/app/connection/index.ts`, `front/app/connection/pages/mail.vue`, `front/app/connection/pages/permissions.vue`, `front/app/connection/services/permissionDashboardSources.ts` |
| `app/connection` | `app/calendar` | `front/app/connection/pages/calendars.vue`, `front/app/connection/services/calendarService.ts` |
| `app/connection` | `app/console` | `front/app/connection/components/ConnectionForm.vue`, `front/app/connection/components/ConsoleSoftwareBadges.vue` |
| `app/connection` | `app/services` | `front/app/connection/components/AuthorizationManager.vue`, `front/app/connection/components/ConnectionForm.vue`, `front/app/connection/components/ConnectionList.vue`, `front/app/connection/services/connectionService.ts`, `front/app/connection/services/permissionDashboardSources.ts` |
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
| `app/conversation` | `app/topic` | `front/app/conversation/components/ConversationHistory.vue`, `front/app/conversation/components/ConversationRoundDetail.vue` |
| `app/conversation` | `app/work` | `front/app/conversation/components/ConversationExecutionDetails.vue`, `front/app/conversation/components/ConversationRoundDetail.vue`, `front/app/conversation/types.ts` |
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
| `app/file_share` | `core/util` | `front/app/file_share/components/AgentFileBrowser.vue`, `front/app/file_share/components/FileEntryActions.vue`, `front/app/file_share/components/FileIndexPanel.vue`, `front/app/file_share/components/FileTile.vue`, `front/app/file_share/components/MailMessageDialog.vue`, `front/app/file_share/components/PendingAttachmentList.vue`, `front/app/file_share/components/PendingAttachmentThumbnail.vue`, `front/app/file_share/pages/index.vue`, `front/app/file_share/pages/settings.vue`, `front/app/file_share/presentation.ts`, `front/app/file_share/richContent.ts`, `front/app/file_share/services/fileBrowserService.ts`, `front/app/file_share/stores/fileSchemeStore.ts` |
| `app/goal` | `app/agent` | `front/app/goal/components/GoalOverview.vue`, `front/app/goal/pages/index.vue` |
| `app/goal` | `core/api` | `front/app/goal/components/GoalCategoryManager.vue`, `front/app/goal/pages/index.vue`, `front/app/goal/services/categoryService.ts`, `front/app/goal/services/goalService.ts`, `front/app/goal/stores/goalCategoryStore.ts`, `front/app/goal/stores/goalStore.ts` |
| `app/goal` | `core/authorize` | `front/app/goal/components/GoalAgendaPanel.vue`, `front/app/goal/components/GoalProcessRunButton.vue`, `front/app/goal/navigation.ts`, `front/app/goal/pages/index.vue`, `front/app/goal/stores/goalStore.ts` |
| `app/goal` | `core/navigation` | `front/app/goal/navigation.ts`, `front/app/goal/pages/index.vue` |
| `app/goal` | `core/user` | `front/app/goal/pages/index.vue`, `front/app/goal/stores/goalStore.ts` |
| `app/goal` | `core/util` | `front/app/goal/components/GoalAgendaPanel.vue`, `front/app/goal/components/GoalCategoryManager.vue`, `front/app/goal/components/GoalOverview.vue`, `front/app/goal/components/GoalProcessRunButton.vue`, `front/app/goal/components/GoalRecurrenceEditor.vue`, `front/app/goal/pages/index.vue`, `front/app/goal/presentation.ts`, `front/app/goal/richContent.ts`, `front/app/goal/stores/goalCategoryStore.ts` |
| `app/goal` | `core/websocket` | `front/app/goal/stores/goalStore.ts` |
| `app/harnesses` | `core/api` | `front/app/harnesses/services/harnessService.ts`, `front/app/harnesses/stores/harnessCatalogueStore.ts` |
| `app/harnesses` | `core/authorize` | `front/app/harnesses/components/HarnessCatalogGrid.vue`, `front/app/harnesses/components/HarnessEditor.vue`, `front/app/harnesses/components/HarnessExecutionSettings.vue` |
| `app/harnesses` | `core/params` | `front/app/harnesses/components/HarnessPipelineSettings.vue`, `front/app/harnesses/components/HarnessPreferences.vue`, `front/app/harnesses/components/WorkExecutionSettings.vue`, `front/app/harnesses/runtimeSettings.ts`, `front/app/harnesses/settings.ts` |
| `app/harnesses` | `core/util` | `front/app/harnesses/components/HarnessCatalogGrid.vue`, `front/app/harnesses/components/HarnessEditor.vue`, `front/app/harnesses/components/HarnessExecutionSettings.vue`, `front/app/harnesses/settings.ts`, `front/app/harnesses/stores/harnessCatalogueStore.ts` |
| `app/incident` | `core/api` | `front/app/incident/pages/index.vue`, `front/app/incident/services/incidentService.ts` |
| `app/incident` | `core/authorize` | `front/app/incident/navigation.ts`, `front/app/incident/pages/index.vue` |
| `app/incident` | `core/navigation` | `front/app/incident/navigation.ts`, `front/app/incident/pages/index.vue` |
| `app/incident` | `core/util` | `front/app/incident/pages/index.vue` |
| `app/index` | `app/agent` | `front/app/index/components/AgentPreview.vue`, `front/app/index/components/AgentWorkspace.vue`, `front/app/index/components/DashboardAgentTable.vue`, `front/app/index/components/DashboardLiveActivity.vue`, `front/app/index/components/HomeAgentProfile.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/pages/agent.vue` |
| `app/index` | `app/connection` | `front/app/index/pages/services.vue` |
| `app/index` | `app/conversation` | `front/app/index/pages/work.vue` |
| `app/index` | `app/harnesses` | `front/app/index/components/AgentWorkspace.vue` |
| `app/index` | `app/llm` | `front/app/index/components/AgentWorkspace.vue`, `front/app/index/components/DashboardLiveActivity.vue`, `front/app/index/components/Sidebar.vue`, `front/app/index/pages/work.vue` |
| `app/index` | `app/onboarding` | `front/app/index/components/HomeActionCenter.vue`, `front/app/index/pages/index.vue`, `front/app/index/pages/welcome.vue` |
| `app/index` | `app/process` | `front/app/index/pages/work.vue` |
| `app/index` | `app/project` | `front/app/index/pages/index.vue` |
| `app/index` | `app/services` | `front/app/index/pages/services.vue`, `front/app/index/pages/tool-inventory.vue` |
| `app/index` | `app/voice` | `front/app/index/pages/work.vue` |
| `app/index` | `app/work` | `front/app/index/components/DashboardLiveActivity.vue`, `front/app/index/pages/work.vue` |
| `app/index` | `core/api` | `front/app/index/components/AgentWorkspace.vue`, `front/app/index/pages/agent.vue`, `front/app/index/pages/work.vue`, `front/app/index/services/dashboardService.ts`, `front/app/index/services/homeService.ts`, `front/app/index/stores/dashboardStore.ts` |
| `app/index` | `core/authorize` | `front/app/index/components/AgentWorkspace.vue`, `front/app/index/components/DashboardLiveActivity.vue`, `front/app/index/components/HomeActionCenter.vue`, `front/app/index/components/HomeConnected.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/navigation.ts`, `front/app/index/pages/agent.vue`, `front/app/index/pages/index.vue`, `front/app/index/pages/services.vue`, `front/app/index/pages/welcome.vue`, `front/app/index/pages/work.vue`, `front/app/index/stores/dashboardStore.ts` |
| `app/index` | `core/navigation` | `front/app/index/components/HomeActionCenter.vue`, `front/app/index/components/HomeConnected.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/components/MainLayout.vue`, `front/app/index/components/Sidebar.vue`, `front/app/index/navigation.ts`, `front/app/index/pages/agent.vue`, `front/app/index/pages/services.vue`, `front/app/index/pages/work.vue` |
| `app/index` | `core/params` | `front/app/index/components/AgentWorkspace.vue` |
| `app/index` | `core/settings` | `front/app/index/components/HomePublic.vue`, `front/app/index/components/MainLayout.vue`, `front/app/index/components/Sidebar.vue`, `front/app/index/components/SidebarFooter.vue`, `front/app/index/environmentPresentation.ts`, `front/app/index/navigation.ts`, `front/app/index/pages/about.vue`, `front/app/index/pages/graphic-reference.vue`, `front/app/index/pages/tool-inventory.vue`, `front/app/index/router.ts` |
| `app/index` | `core/team` | `front/app/index/components/AgentWorkspace.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/pages/agent.vue` |
| `app/index` | `core/user` | `front/app/index/components/HomeActionCenter.vue`, `front/app/index/components/HomePublic.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/components/MainLayout.vue`, `front/app/index/pages/index.vue`, `front/app/index/pages/welcome.vue`, `front/app/index/stores/dashboardStore.ts` |
| `app/index` | `core/util` | `front/app/index/components/AgentPreview.vue`, `front/app/index/components/AgentWorkspace.vue`, `front/app/index/components/DashboardAgentTable.vue`, `front/app/index/components/DashboardLiveActivity.vue`, `front/app/index/components/DashboardUsageChart.vue`, `front/app/index/components/HomeActionCenter.vue`, `front/app/index/components/HomeAgentProfile.vue`, `front/app/index/components/HomeConnected.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/environmentPresentation.ts`, `front/app/index/graphic-reference/GalleryDialogCard.vue`, `front/app/index/graphic-reference/GalleryForms.vue`, `front/app/index/graphic-reference/GalleryNavigation.vue`, `front/app/index/graphic-reference/GalleryPatterns.vue`, `front/app/index/index.ts`, `front/app/index/pages/about.vue`, `front/app/index/pages/agent.vue`, `front/app/index/pages/graphic-reference.vue`, `front/app/index/pages/license.vue`, `front/app/index/pages/services.vue`, `front/app/index/pages/work.vue` |
| `app/index` | `core/websocket` | `front/app/index/components/DashboardLiveActivity.vue` |
| `app/lab` | `app/work` | `front/app/lab/pages/ai-evaluations.vue` |
| `app/lab` | `core/api` | `front/app/lab/components/LabComparisonDialog.vue`, `front/app/lab/components/LabHumanReviewDialog.vue`, `front/app/lab/components/LabSyntheticDatasetDialog.vue`, `front/app/lab/components/LabWorkbench.vue`, `front/app/lab/services/dispatcherEvaluationService.ts`, `front/app/lab/services/evaluationService.ts`, `front/app/lab/services/labWorkbenchService.ts`, `front/app/lab/services/mechanismEvaluationService.ts`, `front/app/lab/services/processCampaignService.ts` |
| `app/lab` | `core/authorize` | `front/app/lab/access.ts`, `front/app/lab/components/WorkLabCaptureMenu.vue`, `front/app/lab/pages/[section].vue`, `front/app/lab/pages/ai-evaluations.vue`, `front/app/lab/pages/index.vue`, `front/app/lab/pages/processes.vue` |
| `app/lab` | `core/navigation` | `front/app/lab/navigation.ts`, `front/app/lab/pages/ai-evaluations.vue`, `front/app/lab/pages/index.vue` |
| `app/lab` | `core/util` | `front/app/lab/components/LabCaptureConfirmation.vue`, `front/app/lab/components/LabComparisonDialog.vue`, `front/app/lab/components/LabCostComparison.vue`, `front/app/lab/components/LabDatasetCaptureDialog.vue`, `front/app/lab/components/LabHumanReviewDialog.vue`, `front/app/lab/components/LabResultsPanel.vue`, `front/app/lab/components/LabValueEditor.vue`, `front/app/lab/components/LabWorkbench.vue`, `front/app/lab/components/MemoryExtractionCaseEditor.vue`, `front/app/lab/components/TopicMessageRangeImportDialog.vue`, `front/app/lab/pages/ai-evaluations.vue`, `front/app/lab/pages/index.vue`, `front/app/lab/pages/processes.vue`, `front/app/lab/stores/evaluationStore.ts`, `front/app/lab/textPresentation.ts` |
| `app/llm` | `app/agent` | `front/app/llm/components/LlmActivityPanel.vue`, `front/app/llm/components/LlmCall.vue`, `front/app/llm/components/LlmCallDetails.vue`, `front/app/llm/presentation.ts` |
| `app/llm` | `core/api` | `front/app/llm/components/ExternalClientConfigDialog.vue`, `front/app/llm/components/LlmActivityPanel.vue`, `front/app/llm/components/LlmCallStopButton.vue`, `front/app/llm/components/LlmCalls.vue`, `front/app/llm/components/ProviderQuotaPanel.vue`, `front/app/llm/pages/usage.vue`, `front/app/llm/services/budgetService.ts`, `front/app/llm/services/llmCallService.ts`, `front/app/llm/services/llmProfileService.ts`, `front/app/llm/services/llmProviderService.ts`, `front/app/llm/services/personalLlmService.ts`, `front/app/llm/services/profileCatalogService.ts`, `front/app/llm/stores/llmProviderStore.ts`, `front/app/llm/useLlmCallProgress.ts`, `front/app/llm/useLlmInvalidation.ts` |
| `app/llm` | `core/authorize` | `front/app/llm/components/ConfiguredLlmManager.vue`, `front/app/llm/components/CustomProviderDialog.vue`, `front/app/llm/components/ExternalClientConfigButton.vue`, `front/app/llm/components/LlmActivityPanel.vue`, `front/app/llm/components/LlmCallStopButton.vue`, `front/app/llm/components/LlmCalls.vue`, `front/app/llm/components/LlmUsageManager.vue`, `front/app/llm/components/ProviderConfigPanel.vue`, `front/app/llm/components/ProviderListPanel.vue`, `front/app/llm/components/ProviderModelsPanel.vue`, `front/app/llm/components/ProviderWorkspace.vue`, `front/app/llm/navigation.ts`, `front/app/llm/pages/index.vue`, `front/app/llm/useLlmCallProgress.ts` |
| `app/llm` | `core/navigation` | `front/app/llm/navigation.ts`, `front/app/llm/pages/index.vue` |
| `app/llm` | `core/user` | `front/app/llm/components/ProviderConfigPanel.vue`, `front/app/llm/components/SidebarBudget.vue`, `front/app/llm/pages/usage.vue`, `front/app/llm/tokenAction.ts`, `front/app/llm/userTab.ts` |
| `app/llm` | `core/util` | `front/app/llm/components/BudgetCreditRequests.vue`, `front/app/llm/components/BudgetGauge.vue`, `front/app/llm/components/ChatGptConnectionCards.vue`, `front/app/llm/components/ConfiguredLlmManager.vue`, `front/app/llm/components/ExternalClientConfigDialog.vue`, `front/app/llm/components/LlmActivityPanel.vue`, `front/app/llm/components/LlmCall.vue`, `front/app/llm/components/LlmCallDetails.vue`, `front/app/llm/components/LlmCallStopButton.vue`, `front/app/llm/components/LlmCallWorkDetail.vue`, `front/app/llm/components/LlmCalls.vue`, `front/app/llm/components/LlmUsageManager.vue`, `front/app/llm/components/PersonalChatGptConnection.vue`, `front/app/llm/components/ProviderConfigPanel.vue`, `front/app/llm/components/ProviderDeviceDialog.vue`, `front/app/llm/components/ProviderModelsPanel.vue`, `front/app/llm/components/ProviderQuotaPanel.vue`, `front/app/llm/components/ProviderWorkspace.vue`, `front/app/llm/components/SidebarBudget.vue`, `front/app/llm/index.ts`, `front/app/llm/pages/index.vue`, `front/app/llm/pages/usage.vue`, `front/app/llm/stores/llmProfileStore.ts`, `front/app/llm/stores/llmProviderStore.ts`, `front/app/llm/useEditorVoice.ts`, `front/app/llm/workColors.ts` |
| `app/llm` | `core/websocket` | `front/app/llm/components/LlmActivityPanel.vue`, `front/app/llm/components/LlmCalls.vue`, `front/app/llm/useLlmCallProgress.ts`, `front/app/llm/useLlmInvalidation.ts` |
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
| `app/process` | `app/file_share` | `front/app/process/components/ProcessInputEditor.vue` |
| `app/process` | `app/share` | `front/app/process/components/NativeProcessEditor.vue`, `front/app/process/components/ProcessSharingDraft.vue`, `front/app/process/services/nativeProcessService.ts` |
| `app/process` | `app/work` | `front/app/process/components/ProcessRunDetailContent.vue` |
| `app/process` | `core/api` | `front/app/process/services/catalogueService.ts`, `front/app/process/services/nativeProcessService.ts`, `front/app/process/services/processResourceService.ts`, `front/app/process/services/processService.ts`, `front/app/process/stores/catalogueStore.ts` |
| `app/process` | `core/authorize` | `front/app/process/components/ExternalProcessEditor.vue`, `front/app/process/components/ExternalRunDialog.vue`, `front/app/process/components/NativeActivityDetails.vue`, `front/app/process/components/NativeProcessEditor.vue`, `front/app/process/components/NativeRunPanel.vue`, `front/app/process/components/ProcessSimulationFixtures.vue`, `front/app/process/navigation.ts`, `front/app/process/pages/index.vue` |
| `app/process` | `core/navigation` | `front/app/process/components/ExternalProcessEditor.vue`, `front/app/process/components/NativeProcessEditor.vue`, `front/app/process/navigation.ts`, `front/app/process/pages/index.vue` |
| `app/process` | `core/util` | `front/app/process/components/BpmnCanvas.vue`, `front/app/process/components/ExternalProcessEditor.vue`, `front/app/process/components/ExternalRunDialog.vue`, `front/app/process/components/NativeActivityDetails.vue`, `front/app/process/components/NativeProcessEditor.vue`, `front/app/process/components/NativeRunDialog.vue`, `front/app/process/components/NativeRunPanel.vue`, `front/app/process/components/NativeRunsTable.vue`, `front/app/process/components/ProcessActors.vue`, `front/app/process/components/ProcessCompletionRulesDialog.vue`, `front/app/process/components/ProcessInputEditor.vue`, `front/app/process/components/ProcessPreview.vue`, `front/app/process/components/ProcessRegressionDialog.vue`, `front/app/process/components/ProcessRunDetailContent.vue`, `front/app/process/components/ProcessRunStatusBadge.vue`, `front/app/process/components/ProcessRunVariables.vue`, `front/app/process/components/ProcessRunsPanel.vue`, `front/app/process/components/ProcessSettingsDialog.vue`, `front/app/process/components/ProcessSharingDraft.vue`, `front/app/process/components/ProcessSimulationDialog.vue`, `front/app/process/components/ProcessThumbnail.vue`, `front/app/process/components/ProcessVariableDeclarations.vue`, `front/app/process/components/ProcessVariableHistory.vue`, `front/app/process/composables/useProcessRunHistory.ts`, `front/app/process/contracts.ts`, `front/app/process/index.ts`, `front/app/process/pages/index.vue`, `front/app/process/richContent.ts`, `front/app/process/services/nativeProcessService.ts` |
| `app/process` | `core/websocket` | `front/app/process/components/ExternalRunDialog.vue`, `front/app/process/components/NativeRunPanel.vue`, `front/app/process/components/ProcessRunsPanel.vue`, `front/app/process/composables/useProcessRunRefresh.ts` |
| `app/project` | `app/agent` | `front/app/project/components/TaskActivity.vue` |
| `app/project` | `app/file_share` | `front/app/project/components/TaskAttachment.vue`, `front/app/project/components/TaskAttachmentInput.vue` |
| `app/project` | `app/share` | `front/app/project/components/ProjectDialog.vue`, `front/app/project/components/TaskProperties.vue`, `front/app/project/detailTypes.ts`, `front/app/project/pages/index.vue`, `front/app/project/service.ts` |
| `app/project` | `app/topic` | `front/app/project/components/TaskLinks.vue`, `front/app/project/pages/index.vue` |
| `app/project` | `core/api` | `front/app/project/components/TaskDialog.vue`, `front/app/project/projectSession.ts`, `front/app/project/service.ts`, `front/app/project/useProjectReader.ts` |
| `app/project` | `core/authorize` | `front/app/project/components/CategorySelect.vue`, `front/app/project/components/TaskAttachment.vue`, `front/app/project/components/TaskDialog.vue`, `front/app/project/components/TaskLinks.vue`, `front/app/project/navigation.ts`, `front/app/project/pages/index.vue`, `front/app/project/pages/projects.vue`, `front/app/project/pages/settings.vue`, `front/app/project/richContent.ts`, `front/app/project/useProjectReader.ts` |
| `app/project` | `core/navigation` | `front/app/project/navigation.ts`, `front/app/project/pages/index.vue`, `front/app/project/pages/projects.vue`, `front/app/project/pages/settings.vue` |
| `app/project` | `core/user` | `front/app/project/components/TaskActivity.vue`, `front/app/project/components/TaskProperties.vue`, `front/app/project/projectSession.ts` |
| `app/project` | `core/util` | `front/app/project/components/CategoryDialog.vue`, `front/app/project/components/CategorySelect.vue`, `front/app/project/components/Kanban.vue`, `front/app/project/components/ProjectCard.vue`, `front/app/project/components/ProjectCatalogEditor.vue`, `front/app/project/components/ProjectDialog.vue`, `front/app/project/components/ProjectResourceCard.vue`, `front/app/project/components/ProjectSelect.vue`, `front/app/project/components/TaskActivity.vue`, `front/app/project/components/TaskAttachment.vue`, `front/app/project/components/TaskAttachmentInput.vue`, `front/app/project/components/TaskChildren.vue`, `front/app/project/components/TaskDialog.vue`, `front/app/project/components/TaskLinks.vue`, `front/app/project/components/TaskProperties.vue`, `front/app/project/components/TaskTracking.vue`, `front/app/project/components/TaskWork.vue`, `front/app/project/components/TimeDialog.vue`, `front/app/project/interface.ts`, `front/app/project/pages/index.vue`, `front/app/project/pages/projects.vue`, `front/app/project/pages/settings.vue`, `front/app/project/richContent.ts` |
| `app/project` | `core/websocket` | `front/app/project/useProjectReader.ts` |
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
| `app/topic` | `core/api` | `front/app/topic/components/TopicBadge.vue`, `front/app/topic/components/TopicSelect.vue`, `front/app/topic/composables/useTopicRefs.ts`, `front/app/topic/services/topicService.ts` |
| `app/topic` | `core/authorize` | `front/app/topic/components/TopicBadge.vue`, `front/app/topic/components/TopicDetail.vue`, `front/app/topic/components/TopicSelect.vue`, `front/app/topic/navigation.ts`, `front/app/topic/pages/index.vue` |
| `app/topic` | `core/navigation` | `front/app/topic/components/TopicDetail.vue`, `front/app/topic/navigation.ts`, `front/app/topic/pages/index.vue` |
| `app/topic` | `core/util` | `front/app/topic/components/TopicDetail.vue`, `front/app/topic/components/TopicFormDialog.vue`, `front/app/topic/components/TopicParticipants.vue`, `front/app/topic/composables/useTopicRefs.ts`, `front/app/topic/index.ts`, `front/app/topic/pages/index.vue`, `front/app/topic/richContent.ts`, `front/app/topic/services/topicService.ts` |
| `app/voice` | `app/agent` | `front/app/voice/components/VoiceCallHistory.vue`, `front/app/voice/components/VoiceConversationDetail.vue` |
| `app/voice` | `app/lab` | `front/app/voice/components/VoiceConversationDetail.vue` |
| `app/voice` | `app/llm` | `front/app/voice/components/VoiceConversationDetail.vue`, `front/app/voice/services/voiceConversationService.ts`, `front/app/voice/types.ts` |
| `app/voice` | `app/topic` | `front/app/voice/components/VoiceCallHistory.vue`, `front/app/voice/components/VoiceConversationDetail.vue` |
| `app/voice` | `app/work` | `front/app/voice/components/VoiceConversationDetail.vue`, `front/app/voice/types.ts` |
| `app/voice` | `core/api` | `front/app/voice/services/voiceConversationService.ts` |
| `app/voice` | `core/authorize` | `front/app/voice/components/VoiceCallHistory.vue`, `front/app/voice/components/VoiceConversationDetail.vue` |
| `app/voice` | `core/util` | `front/app/voice/components/VoiceCallHistory.vue`, `front/app/voice/components/VoiceConversationDetail.vue`, `front/app/voice/index.ts`, `front/app/voice/richContent.ts` |
| `app/voice` | `core/websocket` | `front/app/voice/components/VoiceCallHistory.vue` |
| `app/work` | `app/agent` | `front/app/work/components/ActiveWorkItemsPanel.vue`, `front/app/work/components/ActiveWorkNode.vue`, `front/app/work/components/WorkDetail.vue`, `front/app/work/components/WorkFormDialog.vue`, `front/app/work/services/workService.ts`, `front/app/work/stores/workStore.ts`, `front/app/work/types.ts` |
| `app/work` | `app/llm` | `front/app/work/activity.ts`, `front/app/work/components/ExecutionResult.vue`, `front/app/work/components/WorkStartupTiming.vue`, `front/app/work/useWorkActivity.ts` |
| `app/work` | `app/memory` | `front/app/work/components/ExecutionMemoryPanel.vue`, `front/app/work/components/MemoryItemCard.vue` |
| `app/work` | `app/topic` | `front/app/work/components/ActiveWorkItemsPanel.vue`, `front/app/work/components/ActiveWorkNode.vue`, `front/app/work/components/WorkDetail.vue` |
| `app/work` | `core/api` | `front/app/work/components/WorkActivitySummary.vue`, `front/app/work/components/WorkBudget.vue`, `front/app/work/components/WorkCosts.vue`, `front/app/work/components/WorkDetail.vue`, `front/app/work/richContent.ts`, `front/app/work/services/workService.ts`, `front/app/work/useWorkActivity.ts` |
| `app/work` | `core/authorize` | `front/app/work/components/WorkActivitySummary.vue`, `front/app/work/components/WorkDetail.vue`, `front/app/work/components/WorkFormDialog.vue`, `front/app/work/components/WorkRowMenu.vue`, `front/app/work/navigation.ts`, `front/app/work/useWorkActivity.ts` |
| `app/work` | `core/i18n` | `front/app/work/services/workStatusService.ts` |
| `app/work` | `core/navigation` | `front/app/work/navigation.ts` |
| `app/work` | `core/user` | `front/app/work/components/WorkDetail.vue`, `front/app/work/stores/workStore.ts` |
| `app/work` | `core/util` | `front/app/work/components/ActiveWorkItemsPanel.vue`, `front/app/work/components/ActiveWorkNode.vue`, `front/app/work/components/DispatchResult.vue`, `front/app/work/components/ExecutionResult.vue`, `front/app/work/components/MemoryItemCard.vue`, `front/app/work/components/PlannerResult.vue`, `front/app/work/components/WorkCosts.vue`, `front/app/work/components/WorkDetail.vue`, `front/app/work/components/WorkFormDialog.vue`, `front/app/work/components/WorkRowMenu.vue`, `front/app/work/index.ts`, `front/app/work/richContent.ts`, `front/app/work/services/workStatusService.ts`, `front/app/work/useWorkActivity.ts` |
| `app/work` | `core/websocket` | `front/app/work/stores/workStore.ts`, `front/app/work/useWorkActivity.ts` |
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
| `core/params` | `core/authorize` | `front/core/params/components/BridgeSettingsPanel.vue`, `front/core/params/components/DreamSettingsPanel.vue`, `front/core/params/components/LogCleanupPanel.vue`, `front/core/params/components/MessagingSettingsPanel.vue`, `front/core/params/components/PreferencesSectionPage.vue`, `front/core/params/components/PromptSettingEditor.vue`, `front/core/params/components/SettingFieldControl.vue`, `front/core/params/components/SettingsFields.vue` |
| `core/params` | `core/navigation` | `front/core/params/components/PreferencesMenuGrid.vue`, `front/core/params/components/PreferencesSectionPage.vue`, `front/core/params/navigation.ts`, `front/core/params/pages/index.vue` |
| `core/params` | `core/util` | `front/core/params/components/MessagingSettingsPanel.vue`, `front/core/params/components/PreferencesMenuGrid.vue`, `front/core/params/components/PreferencesSectionPage.vue`, `front/core/params/components/PromptSettingEditor.vue`, `front/core/params/components/SettingFieldControl.vue`, `front/core/params/pages/index.vue`, `front/core/params/settingsTypes.ts`, `front/core/params/stores/paramsStore.ts` |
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
| `app.file_share` | 15 | `app.agent`, `app.connection`, `app.console`, `app.conversation`, `app.document`, `app.documentation`, `app.goal`, `app.image`, `app.memory`, `app.messenger`, `app.process`, `app.services`, `app.skill`, `app.work`, `bridge.affine` |
| `app.lab` | 15 | `app.agent`, `app.connection`, `app.conversation`, `app.dataset`, `app.dream`, `app.goal`, `app.llm`, `app.memory`, `app.messenger`, `app.process`, `app.services`, `app.skill`, `app.topic`, `app.voice`, `app.work` |
| `app.dream` | 14 | `app.agent`, `app.connection`, `app.contact`, `app.conversation`, `app.dataset`, `app.document`, `app.goal`, `app.llm`, `app.memory`, `app.messenger`, `app.process`, `app.topic`, `app.voice`, `app.work` |
| `app.topic` | 11 | `app.agent`, `app.connection`, `app.conversation`, `app.dataset`, `app.document`, `app.llm`, `app.memory`, `app.messenger`, `app.process`, `app.services`, `app.work` |
| `app.chat` | 10 | `app.agent`, `app.browser`, `app.code`, `app.conversation`, `app.document`, `app.file_share`, `app.messenger`, `app.services`, `app.topic`, `app.voice` |
| `app.document` | 10 | `app.agent`, `app.conversation`, `app.file_share`, `app.goal`, `app.llm`, `app.memory`, `app.process`, `app.services`, `app.share`, `app.work` |
| `app.memory` | 10 | `app.agent`, `app.conversation`, `app.document`, `app.goal`, `app.llm`, `app.process`, `app.services`, `app.topic`, `app.voice`, `app.work` |
| `app.process` | 10 | `app.agent`, `app.console`, `app.dataset`, `app.document`, `app.file_share`, `app.llm`, `app.memory`, `app.services`, `app.share`, `app.work` |
| `app.conversation` | 9 | `app.agent`, `app.code`, `app.connection`, `app.file_share`, `app.llm`, `app.messenger`, `app.process`, `app.services`, `app.work` |
| `app.harness` | 9 | `app.agent`, `app.console`, `app.conversation`, `app.file_share`, `app.llm`, `app.messenger`, `app.process`, `app.services`, `app.skill` |
| `app.llm` | 9 | `app.agent`, `app.connection`, `app.conversation`, `app.file_share`, `app.mcp`, `app.messenger`, `app.process`, `app.services`, `app.work` |
| `app.services` | 9 | `app.agent`, `app.connection`, `app.console`, `app.documentation`, `app.file_share`, `app.llm`, `app.messenger`, `app.util`, `app.work` |
| `app.voice` | 9 | `app.agent`, `app.connection`, `app.conversation`, `app.llm`, `app.memory`, `app.messenger`, `app.process`, `app.services`, `app.work` |
| `app.agent` | 8 | `app.file_share`, `app.image`, `app.llm`, `app.messenger`, `app.process`, `app.services`, `app.share`, `app.skill` |
| `app.messenger` | 8 | `app.agent`, `app.connection`, `app.conversation`, `app.file_share`, `app.llm`, `app.memory`, `app.services`, `app.work` |
| `app.calendar` | 7 | `app.agent`, `app.connection`, `app.contact`, `app.file_share`, `app.memory`, `app.process`, `app.services` |
| `app.contact` | 7 | `app.agent`, `app.conversation`, `app.llm`, `app.memory`, `app.messenger`, `app.services`, `app.work` |
| `app.goal` | 7 | `app.agent`, `app.connection`, `app.llm`, `app.messenger`, `app.process`, `app.services`, `app.work` |
| `app.onboarding` | 7 | `app.agent`, `app.connection`, `app.llm`, `app.messenger`, `app.process`, `app.services`, `app.skill` |
| `app.audio` | 6 | `app.file_share`, `app.llm`, `app.messenger`, `app.services`, `app.work`, `bridge.youtube` |
| `bridge.mail` | 6 | `app.agent`, `app.connection`, `app.contact`, `app.file_share`, `app.messenger`, `app.services` |
| `bridge.nextcloud` | 6 | `app.agent`, `app.connection`, `app.file_share`, `app.messenger`, `app.services`, `app.voice` |
| `app.multimedia` | 5 | `app.agent`, `app.audio`, `app.file_share`, `app.llm`, `app.services` |
| `app.work` | 5 | `app.agent`, `app.goal`, `app.llm`, `app.messenger`, `app.services` |
| `bridge.matrix` | 5 | `app.agent`, `app.connection`, `app.messenger`, `app.services`, `app.voice` |
| `app.browser` | 4 | `app.connection`, `app.file_share`, `app.messenger`, `app.services` |
| `app.console` | 4 | `app.agent`, `app.connection`, `app.file_share`, `app.services` |
| `app.webhook` | 4 | `app.agent`, `app.connection`, `app.services`, `app.work` |
| `bridge.code_server` | 4 | `app.agent`, `app.code`, `app.console`, `app.file_share` |
| `app.dashboard` | 3 | `app.agent`, `app.llm`, `app.work` |
| `app.image` | 3 | `app.file_share`, `app.llm`, `app.services` |
| `app.skill` | 3 | `app.agent`, `app.connection`, `app.services` |
| `bridge.whatsapp` | 3 | `app.connection`, `app.messenger`, `app.services` |
| `app.connection` | 2 | `app.agent`, `app.services` |
| `app.harnesses` | 2 | `app.agent`, `app.services` |
| `app.mcp` | 2 | `app.agent`, `app.services` |
| `app.project` | 2 | `app.services`, `app.share` |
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
| `app.llm` | 42 | `app.agent`, `app.audio`, `app.contact`, `app.conversation`, `app.dashboard`, `app.document`, `app.dream`, `app.goal`, `app.harness`, `app.image`, `app.lab`, `app.memory`, `app.messenger`, `app.multimedia`, `app.onboarding`, `app.process`, `app.services`, `app.topic`, `app.voice`, `app.work`, `bridge.anthropic`, `bridge.azure_speech`, `bridge.byteplus`, `bridge.cerebras`, `bridge.cohere`, `bridge.deepseek`, `bridge.elevenlabs`, `bridge.fireworks`, `bridge.google`, `bridge.groq`, `bridge.huggingface`, `bridge.mammouth`, `bridge.mistral`, `bridge.models_dev`, `bridge.nvidia`, `bridge.ollama`, `bridge.openai`, `bridge.openrouter`, `bridge.perplexity`, `bridge.sunoapi`, `bridge.together`, `bridge.xai` |
| `app.services` | 35 | `app.agent`, `app.audio`, `app.browser`, `app.calendar`, `app.chat`, `app.connection`, `app.console`, `app.contact`, `app.conversation`, `app.document`, `app.file_share`, `app.goal`, `app.harness`, `app.harnesses`, `app.image`, `app.incident`, `app.lab`, `app.llm`, `app.mcp`, `app.memory`, `app.messenger`, `app.multimedia`, `app.onboarding`, `app.plugin`, `app.process`, `app.project`, `app.skill`, `app.topic`, `app.voice`, `app.webhook`, `app.work`, `bridge.mail`, `bridge.matrix`, `bridge.nextcloud`, `bridge.whatsapp` |
| `app.agent` | 31 | `app.calendar`, `app.chat`, `app.connection`, `app.console`, `app.contact`, `app.conversation`, `app.dashboard`, `app.document`, `app.dream`, `app.file_share`, `app.goal`, `app.harness`, `app.harnesses`, `app.lab`, `app.llm`, `app.mcp`, `app.memory`, `app.messenger`, `app.multimedia`, `app.onboarding`, `app.process`, `app.services`, `app.skill`, `app.topic`, `app.voice`, `app.webhook`, `app.work`, `bridge.code_server`, `bridge.mail`, `bridge.matrix`, `bridge.nextcloud` |
| `app.messenger` | 23 | `app.agent`, `app.audio`, `app.browser`, `app.chat`, `app.contact`, `app.conversation`, `app.dream`, `app.file_share`, `app.goal`, `app.harness`, `app.lab`, `app.llm`, `app.onboarding`, `app.services`, `app.topic`, `app.voice`, `app.work`, `bridge.mail`, `bridge.matrix`, `bridge.nextcloud`, `bridge.one_bot`, `bridge.telegram`, `bridge.whatsapp` |
| `app.connection` | 21 | `app.browser`, `app.calendar`, `app.console`, `app.conversation`, `app.dream`, `app.file_share`, `app.goal`, `app.lab`, `app.llm`, `app.messenger`, `app.onboarding`, `app.services`, `app.skill`, `app.topic`, `app.voice`, `app.webhook`, `bridge.mail`, `bridge.matrix`, `bridge.nextcloud`, `bridge.one_bot`, `bridge.whatsapp` |
| `app.file_share` | 20 | `app.agent`, `app.audio`, `app.browser`, `app.calendar`, `app.chat`, `app.console`, `app.conversation`, `app.document`, `app.harness`, `app.image`, `app.llm`, `app.messenger`, `app.multimedia`, `app.process`, `app.services`, `bridge.calendar`, `bridge.code_server`, `bridge.mail`, `bridge.nextcloud`, `bridge.samba` |
| `app.work` | 17 | `app.audio`, `app.contact`, `app.conversation`, `app.dashboard`, `app.document`, `app.dream`, `app.file_share`, `app.goal`, `app.lab`, `app.llm`, `app.memory`, `app.messenger`, `app.process`, `app.services`, `app.topic`, `app.voice`, `app.webhook` |
| `app.process` | 15 | `app.agent`, `app.calendar`, `app.conversation`, `app.document`, `app.dream`, `app.file_share`, `app.goal`, `app.harness`, `app.lab`, `app.llm`, `app.memory`, `app.onboarding`, `app.topic`, `app.voice`, `bridge.n8n` |
| `app.conversation` | 12 | `app.chat`, `app.contact`, `app.document`, `app.dream`, `app.file_share`, `app.harness`, `app.lab`, `app.llm`, `app.memory`, `app.messenger`, `app.topic`, `app.voice` |
| `app.memory` | 10 | `app.calendar`, `app.contact`, `app.document`, `app.dream`, `app.file_share`, `app.lab`, `app.messenger`, `app.process`, `app.topic`, `app.voice` |
| `app.document` | 7 | `app.chat`, `app.dataset`, `app.dream`, `app.file_share`, `app.memory`, `app.process`, `app.topic` |
| `app.goal` | 6 | `app.document`, `app.dream`, `app.file_share`, `app.lab`, `app.memory`, `app.work` |
| `app.voice` | 6 | `app.chat`, `app.dream`, `app.lab`, `app.memory`, `bridge.matrix`, `bridge.nextcloud` |
| `app.console` | 5 | `app.file_share`, `app.harness`, `app.process`, `app.services`, `bridge.code_server` |
| `app.skill` | 5 | `app.agent`, `app.file_share`, `app.harness`, `app.lab`, `app.onboarding` |
| `app.dataset` | 4 | `app.dream`, `app.lab`, `app.process`, `app.topic` |
| `app.share` | 4 | `app.agent`, `app.document`, `app.process`, `app.project` |
| `app.topic` | 4 | `app.chat`, `app.dream`, `app.lab`, `app.memory` |
| `app.code` | 3 | `app.chat`, `app.conversation`, `bridge.code_server` |
| `app.contact` | 3 | `app.calendar`, `app.dream`, `bridge.mail` |
| `app.documentation` | 2 | `app.file_share`, `app.services` |
| `app.image` | 2 | `app.agent`, `app.file_share` |
| `app.audio` | 1 | `app.multimedia` |
| `app.browser` | 1 | `app.chat` |
| `app.calendar` | 1 | `bridge.calendar` |
| `app.dream` | 1 | `app.lab` |
| `app.mcp` | 1 | `app.llm` |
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
- `app.goal` ↔ `app.work`
- `app.llm` ↔ `app.messenger`
- `app.llm` ↔ `app.process`
- `app.llm` ↔ `app.services`
- `app.llm` ↔ `app.work`
- `app.memory` ↔ `app.process`
- `app.memory` ↔ `app.topic`
- `app.memory` ↔ `app.voice`
- `app.messenger` ↔ `app.services`
- `app.messenger` ↔ `app.work`
- `app.services` ↔ `app.work`

### Composantes fortement connexes

- `app.agent`, `app.connection`, `app.console`, `app.conversation`, `app.dataset`, `app.document`, `app.file_share`, `app.goal`, `app.image`, `app.llm`, `app.mcp`, `app.memory`, `app.messenger`, `app.process`, `app.services`, `app.skill`, `app.topic`, `app.voice`, `app.work`

## Métriques de couplage des domaines frontend

> Ces métriques portent sur les imports entre modules `app/*` et `bridge/*`.

### Fan-out frontend

| Module | Nombre | Dépendances |
|---|---:|---|
| `app/index` | 11 | `app/agent`, `app/connection`, `app/conversation`, `app/harnesses`, `app/llm`, `app/onboarding`, `app/process`, `app/project`, `app/services`, `app/voice`, `app/work` |
| `app/chat` | 6 | `app/agent`, `app/conversation`, `app/file_share`, `app/project`, `app/topic`, `app/work` |
| `app/conversation` | 5 | `app/agent`, `app/lab`, `app/llm`, `app/topic`, `app/work` |
| `app/process` | 5 | `app/agent`, `app/dataset`, `app/file_share`, `app/share`, `app/work` |
| `app/voice` | 5 | `app/agent`, `app/lab`, `app/llm`, `app/topic`, `app/work` |
| `app/connection` | 4 | `app/agent`, `app/calendar`, `app/console`, `app/services` |
| `app/project` | 4 | `app/agent`, `app/file_share`, `app/share`, `app/topic` |
| `app/work` | 4 | `app/agent`, `app/llm`, `app/memory`, `app/topic` |
| `app/calendar` | 3 | `app/agent`, `app/goal`, `app/memory` |
| `app/document` | 3 | `app/agent`, `app/share`, `app/topic` |
| `app/memory` | 3 | `app/agent`, `app/document`, `app/share` |
| `app/browser` | 1 | `app/connection` |
| `app/dataset` | 1 | `app/share` |
| `app/dream` | 1 | `app/llm` |
| `app/file_share` | 1 | `app/agent` |
| `app/goal` | 1 | `app/agent` |
| `app/lab` | 1 | `app/work` |
| `app/llm` | 1 | `app/agent` |
| `app/services` | 1 | `app/agent` |
| `app/skill` | 1 | `app/agent` |
| `bridge/ollama` | 1 | `app/llm` |

### Fan-in frontend

| Module | Nombre | Dépendants |
|---|---:|---|
| `app/agent` | 16 | `app/calendar`, `app/chat`, `app/connection`, `app/conversation`, `app/document`, `app/file_share`, `app/goal`, `app/index`, `app/llm`, `app/memory`, `app/process`, `app/project`, `app/services`, `app/skill`, `app/voice`, `app/work` |
| `app/llm` | 6 | `app/conversation`, `app/dream`, `app/index`, `app/voice`, `app/work`, `bridge/ollama` |
| `app/topic` | 6 | `app/chat`, `app/conversation`, `app/document`, `app/project`, `app/voice`, `app/work` |
| `app/work` | 6 | `app/chat`, `app/conversation`, `app/index`, `app/lab`, `app/process`, `app/voice` |
| `app/share` | 5 | `app/dataset`, `app/document`, `app/memory`, `app/process`, `app/project` |
| `app/file_share` | 3 | `app/chat`, `app/process`, `app/project` |
| `app/connection` | 2 | `app/browser`, `app/index` |
| `app/conversation` | 2 | `app/chat`, `app/index` |
| `app/lab` | 2 | `app/conversation`, `app/voice` |
| `app/memory` | 2 | `app/calendar`, `app/work` |
| `app/project` | 2 | `app/chat`, `app/index` |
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
| GET | `/action-authorizations` | `app.services` | `list_requests` | oui | `back-python/app/services/authorization_router.py:42` |
| GET | `/action-authorizations/runtime-permissions` | `app.services` | `list_runtime_permissions` | oui | `back-python/app/services/authorization_router.py:75` |
| DELETE | `/action-authorizations/runtime-permissions/{identifier}` | `app.services` | `delete_runtime_permission` | oui | `back-python/app/services/authorization_router.py:84` |
| GET | `/action-authorizations/runtime-policies` | `app.services` | `read_runtime_policies` | oui | `back-python/app/services/authorization_router.py:94` |
| PUT | `/action-authorizations/runtime-policies` | `app.services` | `update_runtime_policy` | oui | `back-python/app/services/authorization_router.py:111` |
| GET | `/action-authorizations/{identifier}` | `app.services` | `get_request` | oui | `back-python/app/services/authorization_router.py:131` |
| POST | `/action-authorizations/{identifier}/answer` | `app.services` | `answer_request` | oui | `back-python/app/services/authorization_router.py:164` |
| POST | `/action-authorizations/{identifier}/cancel` | `app.services` | `cancel_request` | oui | `back-python/app/services/authorization_router.py:176` |
| POST | `/agent/openai/chat/completions` | `app.agent` | `agent_chat_completions` | oui | `back-python/app/agent/openai_router.py:77` |
| GET | `/agent/openai/models` | `app.agent` | `get_agent_models` | oui | `back-python/app/agent/openai_router.py:66` |
| GET | `/agents` | `app.agent` | `read_agents` | oui | `back-python/app/agent/router.py:206` |
| POST | `/agents` | `app.agent` | `create_agent` | oui | `back-python/app/agent/router.py:273` |
| GET | `/agents/avatar-generation` | `app.agent` | `read_avatar_generation_availability` | oui | `back-python/app/agent/router.py:251` |
| GET | `/agents/drivers` | `app.agent` | `read_executor_drivers` | oui | `back-python/app/agent/router.py:174` |
| GET | `/agents/groups` | `app.agent` | `read_groups` | oui | `back-python/app/agent/router.py:117` |
| POST | `/agents/groups` | `app.agent` | `create_group` | oui | `back-python/app/agent/router.py:137` |
| DELETE | `/agents/groups/{id}` | `app.agent` | `delete_group` | oui | `back-python/app/agent/router.py:159` |
| GET | `/agents/groups/{id}` | `app.agent` | `read_group` | oui | `back-python/app/agent/router.py:126` |
| PUT | `/agents/groups/{id}` | `app.agent` | `update_group` | oui | `back-python/app/agent/router.py:146` |
| GET | `/agents/managers` | `app.agent` | `read_agent_managers` | oui | `back-python/app/agent/router.py:228` |
| GET | `/agents/selection` | `app.agent` | `read_agent_selection` | oui | `back-python/app/agent/router.py:49` |
| GET | `/agents/teams/agents` | `app.agent` | `agents` | oui | `back-python/app/agent/team_router.py:16` |
| PUT | `/agents/teams/{team_id}/members/{agent_id}` | `app.agent` | `update_membership` | oui | `back-python/app/agent/team_router.py:23` |
| GET | `/agents/titles` | `app.agent` | `read_titles` | oui | `back-python/app/agent/router.py:60` |
| POST | `/agents/titles` | `app.agent` | `create_title` | oui | `back-python/app/agent/router.py:80` |
| DELETE | `/agents/titles/{id}` | `app.agent` | `delete_title` | oui | `back-python/app/agent/router.py:102` |
| GET | `/agents/titles/{id}` | `app.agent` | `read_title` | oui | `back-python/app/agent/router.py:69` |
| PUT | `/agents/titles/{id}` | `app.agent` | `update_title` | oui | `back-python/app/agent/router.py:89` |
| GET | `/agents/{agent_id}/mcp-tokens` | `app.mcp` | `list_agent_mcp_tokens` | oui | `back-python/app/mcp/router.py:70` |
| POST | `/agents/{agent_id}/mcp-tokens` | `app.mcp` | `create_agent_mcp_token` | oui | `back-python/app/mcp/router.py:92` |
| DELETE | `/agents/{agent_id}/mcp-tokens/{token_id}` | `app.mcp` | `delete_agent_mcp_token` | oui | `back-python/app/mcp/router.py:146` |
| PUT | `/agents/{agent_id}/mcp-tokens/{token_id}` | `app.mcp` | `update_agent_mcp_token` | oui | `back-python/app/mcp/router.py:120` |
| DELETE | `/agents/{id}` | `app.agent` | `delete_agent` | oui | `back-python/app/agent/router.py:328` |
| GET | `/agents/{id}` | `app.agent` | `read_agent` | oui | `back-python/app/agent/router.py:259` |
| PUT | `/agents/{id}` | `app.agent` | `update_agent` | oui | `back-python/app/agent/router.py:301` |
| DELETE | `/agents/{id}/avatar` | `app.agent` | `delete_avatar` | oui | `back-python/app/agent/router.py:440` |
| GET | `/agents/{id}/avatar` | `app.agent` | `download_avatar` | oui | `back-python/app/agent/router.py:406` |
| POST | `/agents/{id}/avatar` | `app.agent` | `upload_avatar` | oui | `back-python/app/agent/router.py:368` |
| POST | `/agents/{id}/avatar/generate` | `app.agent` | `generate_agent_avatar` | oui | `back-python/app/agent/router.py:342` |
| GET | `/api/docs` | `core.api` | `public_swagger_ui_html` | non | `back-python/core/api.py:239` |
| GET | `/api/health` | `core.api` | `health_check` | non | `back-python/core/api.py:270` |
| GET | `/api/health/live` | `core.api` | `liveness_check` | non | `back-python/core/api.py:275` |
| GET | `/api/health/ready` | `core.api` | `readiness_check` | non | `back-python/core/api.py:281` |
| GET | `/api/openapi.json` | `core.api` | `get_public_openapi_endpoint` | non | `back-python/core/api.py:233` |
| GET | `/auth/avatars/{avatar_key}` | `core.user` | `read_user_avatar` | non | `back-python/core/user/router.py:418` |
| POST | `/auth/invitations/accept` | `core.user` | `accept_user_invitation` | non | `back-python/core/user/router.py:650` |
| POST | `/auth/keep-alive` | `core.user` | `keep_alive` | oui | `back-python/core/user/router.py:391` |
| POST | `/auth/login` | `core.user` | `login` | non | `back-python/core/user/router.py:216` |
| POST | `/auth/login-json` | `core.user` | `login_json` | non | `back-python/core/user/router.py:240` |
| POST | `/auth/logout` | `core.user` | `logout` | non | `back-python/core/user/router.py:333` |
| DELETE | `/auth/me` | `core.user` | `delete_user_me` | oui | `back-python/core/user/router.py:484` |
| GET | `/auth/me` | `core.user` | `read_users_me` | oui | `back-python/core/user/router.py:410` |
| PUT | `/auth/me` | `core.user` | `update_user_me` | oui | `back-python/core/user/router.py:528` |
| DELETE | `/auth/me/avatar` | `core.user` | `delete_user_avatar` | oui | `back-python/core/user/router.py:472` |
| POST | `/auth/me/avatar` | `core.user` | `upload_user_avatar` | oui | `back-python/core/user/router.py:435` |
| GET | `/auth/me/help-dismissals` | `core.user` | `list_help_dismissals` | oui | `back-python/core/user/router.py:504` |
| PUT | `/auth/me/help-dismissals/{help_key}` | `core.user` | `dismiss_help` | oui | `back-python/core/user/router.py:517` |
| GET | `/auth/me/tokens` | `core.user` | `list_my_tokens` | oui | `back-python/core/user/router.py:712` |
| POST | `/auth/me/tokens` | `core.user` | `create_my_token` | oui | `back-python/core/user/router.py:728` |
| DELETE | `/auth/me/tokens/{token_id}` | `core.user` | `delete_my_token` | oui | `back-python/core/user/router.py:771` |
| PUT | `/auth/me/tokens/{token_id}` | `core.user` | `update_my_token` | oui | `back-python/core/user/router.py:749` |
| POST | `/auth/mfa/confirm` | `core.user` | `confirm_mfa` | oui | `back-python/core/user/router.py:294` |
| POST | `/auth/mfa/disable` | `core.user` | `disable_mfa` | oui | `back-python/core/user/router.py:307` |
| POST | `/auth/mfa/recovery-codes` | `core.user` | `regenerate_mfa_recovery_codes` | oui | `back-python/core/user/router.py:320` |
| POST | `/auth/mfa/setup` | `core.user` | `setup_mfa` | oui | `back-python/core/user/router.py:282` |
| GET | `/auth/mfa/status` | `core.user` | `read_mfa_status` | oui | `back-python/core/user/router.py:269` |
| POST | `/auth/platform-smtp/test` | `core.user` | `send_platform_smtp_test` | oui | `back-python/core/user/router.py:657` |
| POST | `/auth/refresh` | `core.user` | `refresh_session` | non | `back-python/core/user/router.py:351` |
| POST | `/auth/register` | `core.user` | `register` | non | `back-python/core/user/router.py:141` |
| GET | `/auth/registration-status` | `core.user` | `registration_status` | non | `back-python/core/user/router.py:129` |
| GET | `/auth/users` | `core.user` | `list_users` | oui | `back-python/core/user/router.py:558` |
| POST | `/auth/users` | `core.user` | `create_user_endpoint` | oui | `back-python/core/user/router.py:595` |
| DELETE | `/auth/users/{user_id}` | `core.user` | `delete_user_endpoint` | oui | `back-python/core/user/router.py:696` |
| GET | `/auth/users/{user_id}` | `core.user` | `read_user` | oui | `back-python/core/user/router.py:670` |
| PUT | `/auth/users/{user_id}` | `core.user` | `update_user_endpoint` | oui | `back-python/core/user/router.py:679` |
| POST | `/auth/users/{user_id}/invitation` | `core.user` | `resend_user_invitation` | oui | `back-python/core/user/router.py:636` |
| GET | `/authorize/assignment-user-options` | `core.authorize` | `assignment_user_options` | oui | `back-python/core/authorize/router.py:141` |
| GET | `/authorize/assignments` | `core.authorize` | `list_assignments` | oui | `back-python/core/authorize/router.py:287` |
| POST | `/authorize/assignments` | `core.authorize` | `create_assignment` | oui | `back-python/core/authorize/router.py:339` |
| DELETE | `/authorize/assignments/{id}` | `core.authorize` | `delete_assignment` | oui | `back-python/core/authorize/router.py:365` |
| PUT | `/authorize/assignments/{id}/default` | `core.authorize` | `set_default_assignment` | oui | `back-python/core/authorize/router.py:422` |
| GET | `/authorize/my-privileges` | `core.authorize` | `get_my_privileges` | oui | `back-python/core/authorize/router.py:70` |
| GET | `/authorize/privilege-lists` | `core.authorize` | `list_privilege_lists` | oui | `back-python/core/authorize/router.py:459` |
| POST | `/authorize/privilege-lists` | `core.authorize` | `create_privilege_list` | oui | `back-python/core/authorize/router.py:470` |
| DELETE | `/authorize/privilege-lists/{id}` | `core.authorize` | `delete_privilege_list` | oui | `back-python/core/authorize/router.py:518` |
| PUT | `/authorize/privilege-lists/{id}` | `core.authorize` | `update_privilege_list` | oui | `back-python/core/authorize/router.py:495` |
| DELETE | `/authorize/privilege-lists/{id}/privileges` | `core.authorize` | `remove_privileges_from_list` | oui | `back-python/core/authorize/router.py:570` |
| POST | `/authorize/privilege-lists/{id}/privileges` | `core.authorize` | `add_privileges_to_list` | oui | `back-python/core/authorize/router.py:539` |
| GET | `/authorize/privileges` | `core.authorize` | `list_privileges` | oui | `back-python/core/authorize/router.py:63` |
| POST | `/authorize/privileges` | `core.authorize` | `create_privilege` | oui | `back-python/core/authorize/router.py:93` |
| DELETE | `/authorize/privileges/{id}` | `core.authorize` | `delete_privilege` | oui | `back-python/core/authorize/router.py:111` |
| GET | `/authorize/role-options` | `core.authorize` | `assignment_role_options` | oui | `back-python/core/authorize/router.py:135` |
| GET | `/authorize/roles` | `core.authorize` | `list_roles` | oui | `back-python/core/authorize/router.py:149` |
| POST | `/authorize/roles` | `core.authorize` | `create_role` | oui | `back-python/core/authorize/router.py:168` |
| DELETE | `/authorize/roles/{id}` | `core.authorize` | `delete_role` | oui | `back-python/core/authorize/router.py:209` |
| GET | `/authorize/roles/{id}` | `core.authorize` | `get_role` | oui | `back-python/core/authorize/router.py:156` |
| PUT | `/authorize/roles/{id}` | `core.authorize` | `update_role` | oui | `back-python/core/authorize/router.py:186` |
| DELETE | `/authorize/roles/{role_id}/privileges` | `core.authorize` | `remove_privileges_from_role` | oui | `back-python/core/authorize/router.py:260` |
| POST | `/authorize/roles/{role_id}/privileges` | `core.authorize` | `add_privileges_to_role` | oui | `back-python/core/authorize/router.py:229` |
| POST | `/authorize/switch-role` | `core.authorize` | `switch_role` | oui | `back-python/core/authorize/router.py:386` |
| GET | `/authorize/users/{user_id}/assignments` | `core.authorize` | `get_user_assignments` | oui | `back-python/core/authorize/router.py:325` |
| GET | `/browser/content` | `app.file_share` | `content` | oui | `back-python/app/file_share/browser_router.py:132` |
| GET | `/browser/entries` | `app.file_share` | `entries` | oui | `back-python/app/file_share/browser_router.py:93` |
| DELETE | `/browser/entry` | `app.file_share` | `delete_entry` | oui | `back-python/app/file_share/browser_router.py:67` |
| PATCH | `/browser/entry` | `app.file_share` | `rename_entry` | oui | `back-python/app/file_share/browser_router.py:60` |
| GET | `/browser/info` | `app.file_share` | `info` | oui | `back-python/app/file_share/browser_router.py:115` |
| POST | `/browser/network/authorize` | `app.browser` | `network_authorization` | non | `back-python/app/browser/router.py:17` |
| GET | `/browser/schemes` | `app.file_share` | `schemes` | oui | `back-python/app/file_share/browser_router.py:74` |
| GET | `/browser/search` | `app.file_share` | `search` | oui | `back-python/app/file_share/browser_router.py:104` |
| GET | `/browser/status` | `app.browser` | `status` | oui | `back-python/app/browser/router.py:34` |
| GET | `/browser/thumbnail` | `app.file_share` | `thumbnail` | oui | `back-python/app/file_share/browser_router.py:122` |
| GET | `/calendars` | `app.calendar` | `read_calendars` | oui | `back-python/app/calendar/router.py:102` |
| POST | `/calendars` | `app.calendar` | `create_calendar` | oui | `back-python/app/calendar/router.py:282` |
| GET | `/calendars/connection-options` | `app.calendar` | `connection_options` | oui | `back-python/app/calendar/router.py:95` |
| GET | `/calendars/events` | `app.calendar` | `read_events` | oui | `back-python/app/calendar/router.py:159` |
| POST | `/calendars/execution-states` | `app.calendar` | `execution_states` | oui | `back-python/app/calendar/router.py:151` |
| GET | `/calendars/reminders` | `app.calendar` | `read_reminders` | oui | `back-python/app/calendar/router.py:134` |
| GET | `/calendars/resources` | `app.calendar` | `search_resources` | oui | `back-python/app/calendar/router.py:117` |
| GET | `/calendars/{calendar_id:int}` | `app.calendar` | `read_calendar` | oui | `back-python/app/calendar/router.py:126` |
| DELETE | `/calendars/{calendar_id}` | `app.calendar` | `delete_calendar` | oui | `back-python/app/calendar/router.py:320` |
| PUT | `/calendars/{calendar_id}` | `app.calendar` | `update_calendar` | oui | `back-python/app/calendar/router.py:306` |
| GET | `/calendars/{calendar_id}/conflicts` | `app.calendar` | `calendar_conflicts` | oui | `back-python/app/calendar/router.py:223` |
| POST | `/calendars/{calendar_id}/events` | `app.calendar` | `create_event` | oui | `back-python/app/calendar/router.py:174` |
| DELETE | `/calendars/{calendar_id}/events/{event_id}` | `app.calendar` | `delete_event` | oui | `back-python/app/calendar/router.py:247` |
| GET | `/calendars/{calendar_id}/events/{event_id}` | `app.calendar` | `event_detail` | oui | `back-python/app/calendar/router.py:206` |
| PUT | `/calendars/{calendar_id}/events/{event_id}` | `app.calendar` | `update_event` | oui | `back-python/app/calendar/router.py:195` |
| GET | `/calendars/{calendar_id}/events/{event_id}/actions` | `app.calendar` | `read_actions` | oui | `back-python/app/calendar/router.py:256` |
| POST | `/calendars/{calendar_id}/events/{event_id}/actions` | `app.calendar` | `create_action` | oui | `back-python/app/calendar/router.py:264` |
| PUT | `/calendars/{calendar_id}/events/{event_id}/actions/{action_id}` | `app.calendar` | `update_action` | oui | `back-python/app/calendar/router.py:273` |
| GET | `/calendars/{calendar_id}/events/{event_id}/history` | `app.calendar` | `event_history` | oui | `back-python/app/calendar/router.py:214` |
| POST | `/calendars/{calendar_id}/events/{event_id}/resolve` | `app.calendar` | `resolve_conflict` | oui | `back-python/app/calendar/router.py:231` |
| POST | `/calendars/{calendar_id}/executions/{execution_id}/relaunch` | `app.calendar` | `relaunch_execution` | oui | `back-python/app/calendar/router.py:296` |
| GET | `/calendars/{calendar_id}/process-options` | `app.calendar` | `read_event_process_options` | oui | `back-python/app/calendar/router.py:185` |
| GET | `/calendars/{calendar_id}/sync-runs` | `app.calendar` | `sync_runs` | oui | `back-python/app/calendar/router.py:240` |
| POST | `/calendars/{calendar_id}/test` | `app.calendar` | `test_calendar` | oui | `back-python/app/calendar/router.py:331` |
| GET | `/catalogue` | `app.process` | `read_catalogue` | oui | `back-python/app/process/router.py:104` |
| GET | `/chat/agents/{agent_id}/avatar` | `app.chat` | `read_agent_avatar` | oui | `back-python/app/chat/router.py:577` |
| GET | `/chat/agents/{agent_id}/profile` | `app.chat` | `read_agent_profile` | oui | `back-python/app/chat/router.py:597` |
| DELETE | `/chat/desktop-screen` | `app.chat` | `disconnect_desktop_screen` | oui | `back-python/app/chat/router.py:246` |
| POST | `/chat/desktop-screen/poll` | `app.chat` | `poll_desktop_screen` | oui | `back-python/app/chat/router.py:230` |
| POST | `/chat/desktop-screen/{identifier}/complete` | `app.chat` | `complete_desktop_screen` | oui | `back-python/app/chat/router.py:255` |
| GET | `/chat/documents/{document_id}/conversation` | `app.chat` | `read_document_conversation_preference` | oui | `back-python/app/chat/router.py:275` |
| PUT | `/chat/documents/{document_id}/conversation` | `app.chat` | `update_document_conversation_preference` | oui | `back-python/app/chat/router.py:288` |
| GET | `/chat/emojis/frequent` | `app.chat` | `read_frequent_emojis` | oui | `back-python/app/chat/router.py:496` |
| POST | `/chat/emojis/usage` | `app.chat` | `create_emoji_usage` | oui | `back-python/app/chat/router.py:505` |
| GET | `/chat/identities` | `app.chat` | `read_identity_mappings` | oui | `back-python/app/chat/router.py:515` |
| DELETE | `/chat/identities/{service_id}` | `app.chat` | `delete_identity_mapping` | oui | `back-python/app/chat/router.py:545` |
| PUT | `/chat/identities/{service_id}` | `app.chat` | `update_identity_mapping` | oui | `back-python/app/chat/router.py:524` |
| GET | `/chat/inbox` | `app.chat` | `read_inbox` | oui | `back-python/app/chat/router.py:451` |
| GET | `/chat/push/configuration` | `app.chat` | `read_push_configuration` | oui | `back-python/app/chat/router.py:463` |
| DELETE | `/chat/push/subscriptions` | `app.chat` | `remove_push_subscription` | oui | `back-python/app/chat/router.py:486` |
| POST | `/chat/push/subscriptions` | `app.chat` | `create_push_subscription` | oui | `back-python/app/chat/router.py:473` |
| GET | `/chat/recipients` | `app.chat` | `read_recipients` | oui | `back-python/app/chat/router.py:552` |
| GET | `/chat/rooms` | `app.chat` | `read_rooms` | oui | `back-python/app/chat/router.py:631` |
| POST | `/chat/rooms` | `app.chat` | `create_room` | oui | `back-python/app/chat/router.py:665` |
| GET | `/chat/rooms/active-agents` | `app.chat` | `read_room_active_agents` | oui | `back-python/app/chat/router.py:624` |
| GET | `/chat/rooms/participants` | `app.chat` | `read_room_participants` | oui | `back-python/app/chat/router.py:612` |
| GET | `/chat/rooms/{room_id}` | `app.chat` | `read_room` | oui | `back-python/app/chat/router.py:695` |
| PATCH | `/chat/rooms/{room_id}` | `app.chat` | `update_room_preferences` | oui | `back-python/app/chat/router.py:715` |
| GET | `/chat/rooms/{room_id}/activity` | `app.chat` | `read_activity` | oui | `back-python/app/chat/router.py:1233` |
| GET | `/chat/rooms/{room_id}/activity/{round_id}` | `app.chat` | `read_activity_detail` | oui | `back-python/app/chat/router.py:1248` |
| POST | `/chat/rooms/{room_id}/activity/{round_id}/control` | `app.chat` | `control_response` | oui | `back-python/app/chat/router.py:1262` |
| PATCH | `/chat/rooms/{room_id}/archive` | `app.chat` | `update_room_archive` | oui | `back-python/app/chat/router.py:733` |
| POST | `/chat/rooms/{room_id}/attachments` | `app.chat` | `create_attachment_message` | oui | `back-python/app/chat/router.py:1526` |
| POST | `/chat/rooms/{room_id}/calls` | `app.chat` | `start_call` | oui | `back-python/app/chat/router.py:1749` |
| GET | `/chat/rooms/{room_id}/calls/active` | `app.chat` | `read_active_call` | oui | `back-python/app/chat/router.py:1808` |
| GET | `/chat/rooms/{room_id}/calls/status` | `app.chat` | `read_voice_call_status` | oui | `back-python/app/chat/router.py:1722` |
| DELETE | `/chat/rooms/{room_id}/calls/{call_id}` | `app.chat` | `stop_call` | oui | `back-python/app/chat/router.py:1867` |
| POST | `/chat/rooms/{room_id}/calls/{call_id}/candidates` | `app.chat` | `add_call_candidate` | oui | `back-python/app/chat/router.py:1832` |
| GET | `/chat/rooms/{room_id}/commands` | `app.chat` | `read_room_commands` | oui | `back-python/app/chat/router.py:774` |
| GET | `/chat/rooms/{room_id}/deep` | `app.chat` | `read_deep_room` | oui | `back-python/app/chat/router.py:788` |
| GET | `/chat/rooms/{room_id}/deep/{submission_id}/events` | `app.chat` | `read_deep_events` | oui | `back-python/app/chat/router.py:794` |
| POST | `/chat/rooms/{room_id}/deep/{submission_id}/fork` | `app.chat` | `fork_deep_room_submission` | oui | `back-python/app/chat/router.py:813` |
| POST | `/chat/rooms/{room_id}/deep/{submission_id}/stop` | `app.chat` | `stop_deep_room_submission` | oui | `back-python/app/chat/router.py:805` |
| POST | `/chat/rooms/{room_id}/dictation` | `app.chat` | `transcribe_dictation` | oui | `back-python/app/chat/router.py:1475` |
| GET | `/chat/rooms/{room_id}/documents` | `app.chat` | `read_room_documents` | oui | `back-python/app/chat/router.py:1300` |
| POST | `/chat/rooms/{room_id}/documents` | `app.chat` | `create_room_document` | oui | `back-python/app/chat/router.py:1330` |
| GET | `/chat/rooms/{room_id}/draft` | `app.chat` | `get_private_draft` | oui | `back-python/app/chat/router.py:1899` |
| PUT | `/chat/rooms/{room_id}/draft` | `app.chat` | `save_private_draft` | oui | `back-python/app/chat/router.py:1906` |
| DELETE | `/chat/rooms/{room_id}/draft/files/{key}` | `app.chat` | `discard_private_draft_file` | oui | `back-python/app/chat/router.py:1928` |
| POST | `/chat/rooms/{room_id}/draft/files/{key}` | `app.chat` | `upload_private_draft_file` | oui | `back-python/app/chat/router.py:1916` |
| GET | `/chat/rooms/{room_id}/files/{file_id}` | `app.chat` | `download_file` | oui | `back-python/app/chat/router.py:1677` |
| PATCH | `/chat/rooms/{room_id}/files/{file_id}` | `app.chat` | `rename_chat_attachment` | oui | `back-python/app/chat/router.py:1667` |
| GET | `/chat/rooms/{room_id}/interactions/{interaction_id}` | `app.chat` | `read_interaction` | oui | `back-python/app/chat/router.py:1376` |
| POST | `/chat/rooms/{room_id}/interactions/{interaction_id}/answer` | `app.chat` | `answer_interaction` | oui | `back-python/app/chat/router.py:1385` |
| GET | `/chat/rooms/{room_id}/messages` | `app.chat` | `read_messages` | oui | `back-python/app/chat/router.py:831` |
| POST | `/chat/rooms/{room_id}/messages` | `app.chat` | `create_message` | oui | `back-python/app/chat/router.py:1405` |
| GET | `/chat/rooms/{room_id}/messages/{message_id}/mcp-apps/{presentation_id}` | `app.chat` | `open_message_mcp_app` | oui | `back-python/app/chat/router.py:860` |
| POST | `/chat/rooms/{room_id}/messages/{message_id}/mcp-apps/{presentation_id}` | `app.chat` | `filter_message_mcp_app` | oui | `back-python/app/chat/router.py:868` |
| GET | `/chat/rooms/{room_id}/messages/{message_id}/previews` | `app.chat` | `read_message_previews` | oui | `back-python/app/chat/router.py:1006` |
| GET | `/chat/rooms/{room_id}/messages/{message_id}/previews/content` | `app.chat` | `read_message_preview_content` | oui | `back-python/app/chat/router.py:1187` |
| GET | `/chat/rooms/{room_id}/messages/{message_id}/previews/image` | `app.chat` | `read_message_preview_image` | oui | `back-python/app/chat/router.py:1134` |
| POST | `/chat/rooms/{room_id}/messages/{message_id}/previews/repository` | `app.chat` | `open_message_directory_repository` | oui | `back-python/app/chat/router.py:1103` |
| POST | `/chat/rooms/{room_id}/messages/{message_id}/speech` | `app.chat` | `read_message_speech` | oui | `back-python/app/chat/router.py:907` |
| PATCH | `/chat/rooms/{room_id}/messages/{message_id}/topic` | `app.chat` | `update_message_topic` | oui | `back-python/app/chat/router.py:975` |
| POST | `/chat/rooms/{room_id}/mute` | `app.chat` | `set_muted` | oui | `back-python/app/chat/router.py:1659` |
| GET | `/chat/rooms/{room_id}/processes` | `app.chat` | `read_room_processes` | oui | `back-python/app/chat/router.py:1358` |
| POST | `/chat/rooms/{room_id}/read` | `app.chat` | `mark_read` | oui | `back-python/app/chat/router.py:1651` |
| GET | `/chat/rooms/{room_id}/repositories` | `app.chat` | `discover_room_repositories` | oui | `back-python/app/chat/router.py:1062` |
| POST | `/chat/rooms/{room_id}/repositories` | `app.chat` | `open_room_repository` | oui | `back-python/app/chat/router.py:1080` |
| GET | `/chat/rooms/{room_id}/speech/status` | `app.chat` | `read_message_speech_status` | oui | `back-python/app/chat/router.py:881` |
| PATCH | `/chat/rooms/{room_id}/topic` | `app.chat` | `update_room_topic` | oui | `back-python/app/chat/router.py:750` |
| GET | `/chat/rooms/{room_id}/work` | `app.chat` | `read_room_work_items` | oui | `back-python/app/chat/router.py:1279` |
| GET | `/chat/status` | `app.chat` | `read_status` | oui | `back-python/app/chat/router.py:441` |
| GET | `/chat/viewer-agents` | `app.chat` | `read_viewer_agents` | oui | `back-python/app/chat/router.py:570` |
| POST | `/code/agents/{agent_id}/repository` | `app.code` | `open_agent_repository` | oui | `back-python/app/code/router.py:26` |
| GET | `/code/rooms/{room_id}` | `app.code` | `room_workspaces` | oui | `back-python/app/code/router.py:52` |
| POST | `/code/sessions/{identifier}/heartbeat` | `app.code` | `heartbeat` | oui | `back-python/app/code/router.py:101` |
| POST | `/code/sessions/{identifier}/navigate` | `app.code` | `navigate_session` | oui | `back-python/app/code/router.py:85` |
| POST | `/code/sessions/{identifier}/resume` | `app.code` | `resume` | oui | `back-python/app/code/router.py:143` |
| GET | `/code/workspaces/{identifier}` | `app.code` | `get_workspace` | oui | `back-python/app/code/router.py:41` |
| POST | `/code/workspaces/{identifier}/sessions` | `app.code` | `create_session` | oui | `back-python/app/code/router.py:68` |
| GET | `/connections` | `app.connection` | `list_connections` | oui | `back-python/app/connection/router.py:340` |
| POST | `/connections` | `app.connection` | `create_connection` | oui | `back-python/app/connection/router.py:370` |
| GET | `/connections/find-by-param` | `app.connection` | `find_agents_by_param` | oui | `back-python/app/connection/router.py:228` |
| GET | `/connections/function-permissions` | `app.connection` | `list_function_permissions` | oui | `back-python/app/connection/router.py:115` |
| GET | `/connections/oauth/client-metadata` | `app.connection` | `oauth_client_metadata` | non | `back-python/app/connection/router.py:162` |
| GET | `/connections/oauth/client-metadata/loopback/{scheme}/{host}/{port}` | `app.connection` | `oauth_local_client_metadata` | non | `back-python/app/connection/router.py:168` |
| GET | `/connections/overview` | `app.connection` | `list_connection_overviews` | oui | `back-python/app/connection/router.py:326` |
| GET | `/connections/permission-options` | `app.connection` | `permission_connection_options` | oui | `back-python/app/connection/router.py:132` |
| POST | `/connections/refresh-tools` | `app.connection` | `refresh_connections_and_tool_catalogs` | oui | `back-python/app/connection/router.py:286` |
| GET | `/connections/service-options` | `app.connection` | `connection_tool_options` | oui | `back-python/app/connection/router.py:124` |
| POST | `/connections/sync-integrated` | `app.connection` | `sync_integrated_connections` | oui | `back-python/app/connection/router.py:298` |
| POST | `/connections/test-mcp-tools` | `app.connection` | `test_mcp_tools` | oui | `back-python/app/connection/router.py:699` |
| DELETE | `/connections/{connection_id}` | `app.connection` | `delete_connection` | oui | `back-python/app/connection/router.py:482` |
| GET | `/connections/{connection_id}` | `app.connection` | `get_connection` | oui | `back-python/app/connection/router.py:356` |
| PATCH | `/connections/{connection_id}` | `app.connection` | `update_connection` | oui | `back-python/app/connection/router.py:412` |
| PUT | `/connections/{connection_id}/capabilities` | `app.connection` | `set_capability_policy` | oui | `back-python/app/connection/router.py:831` |
| GET | `/connections/{connection_id}/functions` | `app.connection` | `list_connection_functions` | oui | `back-python/app/connection/router.py:770` |
| PUT | `/connections/{connection_id}/functions/{function_name}` | `app.connection` | `set_connection_function` | oui | `back-python/app/connection/router.py:779` |
| PUT | `/connections/{connection_id}/functions/{function_name}/global` | `app.connection` | `set_connection_function_global` | oui | `back-python/app/connection/router.py:793` |
| PUT | `/connections/{connection_id}/management-scope` | `app.connection` | `update_management_scope` | oui | `back-python/app/connection/router.py:507` |
| DELETE | `/connections/{connection_id}/oauth` | `app.connection` | `oauth_disconnect` | oui | `back-python/app/connection/router.py:221` |
| GET | `/connections/{connection_id}/oauth` | `app.connection` | `oauth_status` | oui | `back-python/app/connection/router.py:177` |
| POST | `/connections/{connection_id}/oauth/callback` | `app.connection` | `oauth_callback` | oui | `back-python/app/connection/router.py:197` |
| POST | `/connections/{connection_id}/oauth/device` | `app.connection` | `oauth_device` | oui | `back-python/app/connection/router.py:208` |
| POST | `/connections/{connection_id}/oauth/start` | `app.connection` | `oauth_start` | oui | `back-python/app/connection/router.py:187` |
| GET | `/connections/{connection_id}/params` | `app.connection` | `get_connection_params` | oui | `back-python/app/connection/router.py:545` |
| POST | `/connections/{connection_id}/params` | `app.connection` | `create_or_update_param` | oui | `back-python/app/connection/router.py:592` |
| POST | `/connections/{connection_id}/params/bulk` | `app.connection` | `create_or_update_params_bulk` | oui | `back-python/app/connection/router.py:619` |
| DELETE | `/connections/{connection_id}/params/{param_name}` | `app.connection` | `delete_param` | oui | `back-python/app/connection/router.py:681` |
| GET | `/connections/{connection_id}/params/{param_name}` | `app.connection` | `get_single_param` | oui | `back-python/app/connection/router.py:565` |
| PATCH | `/connections/{connection_id}/params/{param_name}` | `app.connection` | `update_connection_param` | oui | `back-python/app/connection/router.py:646` |
| POST | `/connections/{connection_id}/test` | `app.connection` | `test_connection` | oui | `back-python/app/connection/router.py:760` |
| PUT | `/connections/{connection_id}/voice-auto-answer` | `app.connection` | `update_voice_auto_answer` | oui | `back-python/app/connection/router.py:535` |
| PUT | `/connections/{connection_id}/work-delegation-scope` | `app.connection` | `update_work_delegation_scope` | oui | `back-python/app/connection/router.py:521` |
| POST | `/console/connections/{connection_id}/generate-key` | `app.console` | `generate_connection_key` | oui | `back-python/app/console/router.py:99` |
| DELETE | `/console/connections/{connection_id}/helper` | `app.console` | `uninstall_connection_galaris_exec` | oui | `back-python/app/console/router.py:162` |
| POST | `/console/connections/{connection_id}/install-editor` | `app.console` | `install_connection_code_editor` | oui | `back-python/app/console/router.py:195` |
| POST | `/console/connections/{connection_id}/install-helper` | `app.console` | `install_connection_galaris_exec` | oui | `back-python/app/console/router.py:138` |
| GET | `/console/connections/{connection_id}/software` | `app.console` | `connection_software` | oui | `back-python/app/console/router.py:125` |
| POST | `/console/connections/{connection_id}/test` | `app.console` | `test_connection` | oui | `back-python/app/console/router.py:110` |
| POST | `/console/embedded/provision` | `app.console` | `provision_embedded` | oui | `back-python/app/console/router.py:178` |
| POST | `/console/executor/action` | `app.console` | `executor_action` | oui | `back-python/app/console/router.py:239` |
| GET | `/console/executor/availability` | `app.console` | `executor_availability` | oui | `back-python/app/console/router.py:222` |
| GET | `/console/executor/status` | `app.console` | `executor_status` | oui | `back-python/app/console/router.py:228` |
| POST | `/console/host-key/scan` | `app.console` | `scan_host_key` | oui | `back-python/app/console/router.py:80` |
| GET | `/contacts` | `app.contact` | `read_contacts` | oui | `back-python/app/contact/router.py:67` |
| POST | `/contacts` | `app.contact` | `create_contact` | oui | `back-python/app/contact/router.py:84` |
| GET | `/contacts/defaults` | `app.contact` | `read_contact_defaults` | oui | `back-python/app/contact/router.py:36` |
| GET | `/contacts/discovery` | `app.contact` | `read_contact_discovery` | oui | `back-python/app/contact/router.py:55` |
| DELETE | `/contacts/{contact_item_id}` | `app.contact` | `forget_contact` | oui | `back-python/app/contact/router.py:142` |
| GET | `/contacts/{contact_item_id}` | `app.contact` | `read_contact` | oui | `back-python/app/contact/router.py:94` |
| PATCH | `/contacts/{contact_item_id}` | `app.contact` | `update_contact` | oui | `back-python/app/contact/router.py:107` |
| POST | `/contacts/{source_contact_item_id}/merge` | `app.contact` | `merge_contacts` | oui | `back-python/app/contact/router.py:122` |
| GET | `/conversations/agents/{agent_id}/active-work` | `app.conversation` | `read_agent_active_work` | oui | `back-python/app/conversation/router.py:33` |
| GET | `/conversations/messages` | `app.conversation` | `read_conversation_messages` | oui | `back-python/app/conversation/router.py:52` |
| DELETE | `/conversations/rounds/{round_id}` | `app.conversation` | `delete_conversation_round` | oui | `back-python/app/conversation/router.py:161` |
| GET | `/conversations/rounds/{round_id}` | `app.conversation` | `read_conversation_round` | oui | `back-python/app/conversation/router.py:95` |
| GET | `/conversations/rounds/{round_id}/dataset` | `app.conversation` | `export_conversation_round` | oui | `back-python/app/conversation/router.py:123` |
| POST | `/conversations/rounds/{round_id}/delivery-resolution` | `app.conversation` | `resolve_conversation_delivery` | oui | `back-python/app/conversation/router.py:136` |
| PUT | `/conversations/rounds/{round_id}/topic` | `app.conversation` | `update_conversation_round_topic` | oui | `back-python/app/conversation/router.py:101` |
| GET | `/dashboard` | `app.dashboard` | `read_dashboard` | oui | `back-python/app/dashboard/router.py:17` |
| GET | `/datasets` | `app.document` | `list_datasets` | oui | `back-python/app/document/data/router.py:134` |
| POST | `/datasets` | `app.document` | `create_dataset` | oui | `back-python/app/document/data/router.py:149` |
| GET | `/datasets/library/facets` | `app.document` | `library_facets` | oui | `back-python/app/document/data/router.py:175` |
| POST | `/datasets/library/move` | `app.document` | `move_placement` | oui | `back-python/app/document/data/router.py:207` |
| GET | `/datasets/tags` | `app.document` | `list_tags` | oui | `back-python/app/document/data/router.py:159` |
| POST | `/datasets/tags` | `app.document` | `create_tag` | oui | `back-python/app/document/data/router.py:166` |
| DELETE | `/datasets/tags/{identity}` | `app.document` | `delete_tag` | oui | `back-python/app/document/data/router.py:190` |
| PUT | `/datasets/tags/{identity}` | `app.document` | `update_tag` | oui | `back-python/app/document/data/router.py:182` |
| POST | `/datasets/tags/{identity}/sort` | `app.document` | `sort_tag` | oui | `back-python/app/document/data/router.py:199` |
| DELETE | `/datasets/{identity}` | `app.document` | `delete_dataset` | oui | `back-python/app/document/data/router.py:252` |
| GET | `/datasets/{identity}` | `app.document` | `read_dataset` | oui | `back-python/app/document/data/router.py:215` |
| PATCH | `/datasets/{identity}` | `app.document` | `update_dataset` | oui | `back-python/app/document/data/router.py:241` |
| GET | `/datasets/{identity}/attachments` | `app.document` | `attachments` | oui | `back-python/app/document/data/router.py:337` |
| POST | `/datasets/{identity}/attachments` | `app.document` | `attach` | oui | `back-python/app/document/data/router.py:345` |
| PATCH | `/datasets/{identity}/attachments/{attachment_id}` | `app.document` | `rename_dataset_attachment` | oui | `back-python/app/document/data/router.py:355` |
| PUT | `/datasets/{identity}/classification` | `app.document` | `classify` | oui | `back-python/app/document/data/router.py:363` |
| PUT | `/datasets/{identity}/content` | `app.document` | `write_dataset` | oui | `back-python/app/document/data/router.py:223` |
| GET | `/datasets/{identity}/owner` | `app.document` | `owner_options` | oui | `back-python/app/document/data/router.py:292` |
| PATCH | `/datasets/{identity}/owner` | `app.document` | `transfer_owner` | oui | `back-python/app/document/data/router.py:299` |
| GET | `/datasets/{identity}/revisions` | `app.document` | `read_history` | oui | `back-python/app/document/data/router.py:260` |
| GET | `/datasets/{identity}/revisions/{number}` | `app.document` | `read_revision` | oui | `back-python/app/document/data/router.py:267` |
| POST | `/datasets/{identity}/revisions/{number}/restore` | `app.document` | `restore_revision` | oui | `back-python/app/document/data/router.py:275` |
| GET | `/datasets/{identity}/sharing` | `app.document` | `sharing` | oui | `back-python/app/document/data/router.py:285` |
| PUT | `/datasets/{identity}/sharing` | `app.document` | `set_grant` | oui | `back-python/app/document/data/router.py:327` |
| PUT | `/datasets/{identity}/sharing-level` | `app.document` | `sharing_level` | oui | `back-python/app/document/data/router.py:309` |
| GET | `/datasets/{identity}/usages` | `app.document` | `usages` | oui | `back-python/app/document/data/router.py:318` |
| GET | `/definitions` | `app.process` | `read_definitions` | oui | `back-python/app/process/router.py:164` |
| POST | `/definitions` | `app.process` | `create_definition` | oui | `back-python/app/process/router.py:178` |
| POST | `/definitions/sync` | `app.process` | `sync_definitions` | oui | `back-python/app/process/router.py:189` |
| DELETE | `/definitions/{process_id}` | `app.process` | `delete_definition` | oui | `back-python/app/process/router.py:223` |
| GET | `/definitions/{process_id}` | `app.process` | `read_definition` | oui | `back-python/app/process/router.py:201` |
| PUT | `/definitions/{process_id}` | `app.process` | `update_definition` | oui | `back-python/app/process/router.py:207` |
| POST | `/desktop-mcp` | `app.services` | `register_desktop_relay` | oui | `back-python/app/services/desktop_relay_router.py:30` |
| POST | `/desktop-mcp/{identifier}/complete` | `app.services` | `complete_desktop_relay` | non | `back-python/app/services/desktop_relay_router.py:57` |
| POST | `/desktop-mcp/{identifier}/poll` | `app.services` | `poll_desktop_relay` | non | `back-python/app/services/desktop_relay_router.py:44` |
| POST | `/documents` | `app.document` | `create_managed_document` | oui | `back-python/app/document/router.py:246` |
| GET | `/documents/folder-collections` | `app.document` | `read_folder_collection` | oui | `back-python/app/document/router.py:105` |
| GET | `/documents/folder-collections/{folder_id}` | `app.document` | `read_folder_collection` | oui | `back-python/app/document/router.py:105` |
| GET | `/documents/folders` | `app.document` | `read_document_folders` | oui | `back-python/app/document/router.py:587` |
| GET | `/documents/formats` | `app.document` | `read_document_formats` | oui | `back-python/app/document/router.py:97` |
| POST | `/documents/icons/resolve` | `app.document` | `resolve_document_icons` | oui | `back-python/app/document/router.py:435` |
| POST | `/documents/import` | `app.document` | `import_uploaded_document` | oui | `back-python/app/document/router.py:266` |
| POST | `/documents/import-archive` | `app.document` | `expand_document_archive` | oui | `back-python/app/document/router.py:290` |
| GET | `/documents/import-formats` | `app.document` | `read_import_formats` | oui | `back-python/app/document/router.py:254` |
| GET | `/documents/keywords` | `app.document` | `read_document_keywords` | oui | `back-python/app/document/router.py:383` |
| POST | `/documents/library` | `app.document` | `browse_managed_documents` | oui | `back-python/app/document/router.py:401` |
| GET | `/documents/library/agents` | `app.document` | `read_document_agents` | oui | `back-python/app/document/router.py:417` |
| POST | `/documents/library/keywords` | `app.document` | `change_library_keywords` | oui | `back-python/app/document/router.py:425` |
| POST | `/documents/library/owners` | `app.document` | `transfer_document_batch` | oui | `back-python/app/document/router.py:462` |
| POST | `/documents/link-card/thumbnail` | `app.document` | `read_link_card_thumbnail` | oui | `back-python/app/document/router.py:759` |
| PUT | `/documents/order` | `app.document` | `reorder_personal_documents` | oui | `back-python/app/document/router.py:472` |
| POST | `/documents/order/batch` | `app.document` | `move_document_batch` | oui | `back-python/app/document/router.py:452` |
| PUT | `/documents/order/sort` | `app.document` | `sort_personal_documents` | oui | `back-python/app/document/router.py:482` |
| GET | `/documents/owner-options` | `app.document` | `read_document_owner_options` | oui | `back-python/app/document/router.py:602` |
| GET | `/documents/tag-icons` | `app.document` | `read_personal_tag_icons` | oui | `back-python/app/document/router.py:492` |
| POST | `/documents/tag-icons` | `app.document` | `upload_personal_tag_icon` | oui | `back-python/app/document/router.py:497` |
| GET | `/documents/tags` | `app.document` | `read_personal_document_tags` | oui | `back-python/app/document/router.py:523` |
| POST | `/documents/tags` | `app.document` | `create_personal_document_tag` | oui | `back-python/app/document/router.py:529` |
| DELETE | `/documents/tags/{tag_id}` | `app.document` | `delete_personal_document_tag` | oui | `back-python/app/document/router.py:563` |
| PUT | `/documents/tags/{tag_id}` | `app.document` | `update_personal_document_tag` | oui | `back-python/app/document/router.py:555` |
| GET | `/documents/tags/{tag_id}/sharing` | `app.document` | `read_folder_sharing` | oui | `back-python/app/document/router.py:537` |
| PUT | `/documents/tags/{tag_id}/sharing` | `app.document` | `update_folder_sharing` | oui | `back-python/app/document/router.py:546` |
| DELETE | `/documents/{document_id}` | `app.document` | `delete_managed_document` | oui | `back-python/app/document/router.py:965` |
| GET | `/documents/{document_id}` | `app.document` | `read_managed_document` | oui | `back-python/app/document/router.py:921` |
| PATCH | `/documents/{document_id}` | `app.document` | `update_human_document` | oui | `back-python/app/document/router.py:979` |
| GET | `/documents/{document_id}/app-permissions` | `app.document` | `read_app_permissions` | oui | `back-python/app/document/router.py:168` |
| PUT | `/documents/{document_id}/app-permissions/{app_key}/{alias}` | `app.document` | `update_app_permission` | oui | `back-python/app/document/router.py:176` |
| POST | `/documents/{document_id}/apps/{app_id}/datasets/{alias}` | `app.document` | `access_app_dataset` | oui | `back-python/app/document/router.py:187` |
| GET | `/documents/{document_id}/attachments` | `app.document` | `list_document_attachments` | oui | `back-python/app/document/router.py:1214` |
| POST | `/documents/{document_id}/attachments` | `app.document` | `add_document_attachment` | oui | `back-python/app/document/router.py:1233` |
| DELETE | `/documents/{document_id}/attachments/{attachment_id}` | `app.document` | `delete_document_attachment` | oui | `back-python/app/document/router.py:1360` |
| GET | `/documents/{document_id}/attachments/{attachment_id}` | `app.document` | `read_document_attachment` | oui | `back-python/app/document/router.py:1315` |
| PATCH | `/documents/{document_id}/attachments/{attachment_id}` | `app.document` | `rename_document_attachment` | oui | `back-python/app/document/router.py:1284` |
| GET | `/documents/{document_id}/attachments/{attachment_id}/info` | `app.document` | `read_document_attachment_info` | oui | `back-python/app/document/router.py:1298` |
| GET | `/documents/{document_id}/attachments/{attachment_id}/thumbnail` | `app.document` | `read_document_attachment_thumbnail` | oui | `back-python/app/document/router.py:1253` |
| DELETE | `/documents/{document_id}/collaborators/{agent_id}` | `app.document` | `remove_managed_document_grant` | oui | `back-python/app/document/router.py:1183` |
| PUT | `/documents/{document_id}/collaborators/{agent_id}` | `app.document` | `set_managed_document_grant` | oui | `back-python/app/document/router.py:1149` |
| GET | `/documents/{document_id}/content-revisions` | `app.document` | `list_managed_document_content_revisions` | oui | `back-python/app/document/router.py:648` |
| GET | `/documents/{document_id}/content-revisions/{revision}` | `app.document` | `read_managed_document_content_revision` | oui | `back-python/app/document/router.py:674` |
| GET | `/documents/{document_id}/content-revisions/{revision}/diff` | `app.document` | `diff_managed_document_content_revision` | oui | `back-python/app/document/router.py:698` |
| POST | `/documents/{document_id}/content-revisions/{revision}/restore` | `app.document` | `restore_managed_document_content_revision` | oui | `back-python/app/document/router.py:722` |
| GET | `/documents/{document_id}/dataset-attachments` | `app.document` | `read_document_datasets` | oui | `back-python/app/document/router.py:835` |
| PUT | `/documents/{document_id}/dataset-attachments` | `app.document` | `attach_document_dataset` | oui | `back-python/app/document/router.py:890` |
| DELETE | `/documents/{document_id}/dataset-attachments/{dataset_id}` | `app.document` | `detach_document_dataset` | oui | `back-python/app/document/router.py:902` |
| POST | `/documents/{document_id}/export-bundle` | `app.document` | `export_document_bundle` | oui | `back-python/app/document/router.py:784` |
| POST | `/documents/{document_id}/export-pdf` | `app.document` | `export_managed_document_pdf` | oui | `back-python/app/document/router.py:797` |
| PATCH | `/documents/{document_id}/folder` | `app.document` | `move_managed_document` | oui | `back-python/app/document/router.py:1021` |
| PATCH | `/documents/{document_id}/global-access` | `app.document` | `set_managed_document_global_access` | oui | `back-python/app/document/router.py:1120` |
| DELETE | `/documents/{document_id}/grants/{agent_id}` | `app.document` | `remove_document_grant` | oui | `back-python/app/document/router.py:1417` |
| PUT | `/documents/{document_id}/grants/{agent_id}` | `app.document` | `set_document_grant` | oui | `back-python/app/document/router.py:1385` |
| PUT | `/documents/{document_id}/icon` | `app.document` | `save_document_icon` | oui | `back-python/app/document/router.py:442` |
| POST | `/documents/{document_id}/import-image` | `app.document` | `import_document_image` | oui | `back-python/app/document/router.py:749` |
| GET | `/documents/{document_id}/internal-attachments` | `app.document` | `read_internal_attachments` | oui | `back-python/app/document/router.py:845` |
| PUT | `/documents/{document_id}/internal-attachments` | `app.document` | `change_internal_attachments` | oui | `back-python/app/document/router.py:856` |
| POST | `/documents/{document_id}/link-card` | `app.document` | `create_document_link_card` | oui | `back-python/app/document/router.py:774` |
| PATCH | `/documents/{document_id}/owner` | `app.document` | `change_document_owner` | oui | `back-python/app/document/router.py:1058` |
| PUT | `/documents/{document_id}/parent` | `app.document` | `move_personal_subdocument` | oui | `back-python/app/document/router.py:513` |
| GET | `/documents/{document_id}/process-attachments` | `app.document` | `read_document_processes` | oui | `back-python/app/document/router.py:868` |
| PUT | `/documents/{document_id}/process-attachments` | `app.document` | `attach_document_process` | oui | `back-python/app/document/router.py:878` |
| GET | `/documents/{document_id}/sharing` | `app.document` | `read_document_sharing` | oui | `back-python/app/document/router.py:994` |
| PUT | `/documents/{document_id}/sharing` | `app.document` | `update_document_sharing` | oui | `back-python/app/document/router.py:1002` |
| PUT | `/documents/{document_id}/sharing-level` | `app.document` | `update_document_sharing_level` | oui | `back-python/app/document/router.py:1010` |
| GET | `/documents/{document_id}/source` | `app.document` | `read_document_source` | oui | `back-python/app/document/router.py:946` |
| GET | `/documents/{document_id}/summary` | `app.document` | `read_document_summary` | oui | `back-python/app/document/router.py:127` |
| PUT | `/documents/{document_id}/summary` | `app.document` | `edit_document_summary` | oui | `back-python/app/document/router.py:138` |
| POST | `/documents/{document_id}/summary/regenerate` | `app.document` | `regenerate_document_summary` | oui | `back-python/app/document/router.py:149` |
| PUT | `/documents/{document_id}/tags` | `app.document` | `move_personal_document` | oui | `back-python/app/document/router.py:505` |
| DELETE | `/documents/{document_id}/tags/{tag_id}` | `app.document` | `remove_personal_document_tag` | oui | `back-python/app/document/router.py:579` |
| PUT | `/documents/{document_id}/tags/{tag_id}` | `app.document` | `add_personal_document_tag` | oui | `back-python/app/document/router.py:571` |
| POST | `/documents/{document_id}/thumbnail` | `app.document` | `read_document_thumbnail` | oui | `back-python/app/document/router.py:814` |
| GET | `/dream/memory/{item_id}/actions` | `app.dream` | `read_memory_dream_actions` | oui | `back-python/app/dream/router.py:81` |
| POST | `/dream/memory/{item_id}/actions/{action}` | `app.dream` | `run_memory_dream_action` | oui | `back-python/app/dream/router.py:92` |
| GET | `/dream/overview` | `app.dream` | `read_dream_overview` | oui | `back-python/app/dream/router.py:123` |
| GET | `/dream/receipts` | `app.dream` | `read_dream_receipts` | oui | `back-python/app/dream/router.py:130` |
| GET | `/dream/receipts/{receipt_id}` | `app.dream` | `read_dream_receipt` | oui | `back-python/app/dream/router.py:206` |
| GET | `/dream/runtime` | `app.dream` | `read_dream_runtime` | oui | `back-python/app/dream/router.py:116` |
| GET | `/dream/topic-assignment` | `app.dream` | `read_topic_assignment` | oui | `back-python/app/dream/router.py:165` |
| GET | `/evaluation/candidates` | `app.lab` | `read_candidates` | oui | `back-python/app/lab/router.py:228` |
| GET | `/evaluation/config` | `app.lab` | `read_config` | oui | `back-python/app/lab/router.py:222` |
| GET | `/evaluation/dispatcher/candidates` | `app.lab` | `read_dispatcher_candidates` | oui | `back-python/app/lab/router.py:390` |
| DELETE | `/evaluation/dispatcher/cases/{case_id}` | `app.lab` | `delete_dispatcher_case` | oui | `back-python/app/lab/router.py:435` |
| PATCH | `/evaluation/dispatcher/cases/{case_id}` | `app.lab` | `update_dispatcher_case` | oui | `back-python/app/lab/router.py:424` |
| POST | `/evaluation/dispatcher/cases/{case_id}/duplicate` | `app.lab` | `duplicate_dispatcher_case` | oui | `back-python/app/lab/router.py:446` |
| POST | `/evaluation/dispatcher/cases/{case_id}/generate-expected` | `app.lab` | `generate_dispatcher_expected` | oui | `back-python/app/lab/router.py:475` |
| POST | `/evaluation/dispatcher/cases/{case_id}/restore-source` | `app.lab` | `restore_dispatcher_case` | oui | `back-python/app/lab/router.py:455` |
| GET | `/evaluation/dispatcher/datasets` | `app.lab` | `read_dispatcher_datasets` | oui | `back-python/app/lab/router.py:308` |
| POST | `/evaluation/dispatcher/datasets` | `app.lab` | `create_dispatcher_dataset` | oui | `back-python/app/lab/router.py:318` |
| DELETE | `/evaluation/dispatcher/datasets/{dataset_id}` | `app.lab` | `delete_dispatcher_dataset` | oui | `back-python/app/lab/router.py:357` |
| PATCH | `/evaluation/dispatcher/datasets/{dataset_id}` | `app.lab` | `update_dispatcher_dataset` | oui | `back-python/app/lab/router.py:326` |
| GET | `/evaluation/dispatcher/datasets/{dataset_id}/cases` | `app.lab` | `read_dispatcher_cases` | oui | `back-python/app/lab/router.py:364` |
| POST | `/evaluation/dispatcher/datasets/{dataset_id}/cases` | `app.lab` | `create_dispatcher_case` | oui | `back-python/app/lab/router.py:377` |
| POST | `/evaluation/dispatcher/datasets/{dataset_id}/cases/from-work` | `app.lab` | `import_dispatcher_case` | oui | `back-python/app/lab/router.py:408` |
| GET | `/evaluation/dispatcher/datasets/{dataset_id}/runs` | `app.lab` | `read_dispatcher_runs` | oui | `back-python/app/lab/router.py:503` |
| POST | `/evaluation/dispatcher/datasets/{dataset_id}/runs` | `app.lab` | `start_dispatcher_run` | oui | `back-python/app/lab/router.py:492` |
| GET | `/evaluation/dispatcher/runs/{run_id}` | `app.lab` | `read_dispatcher_run` | oui | `back-python/app/lab/router.py:515` |
| POST | `/evaluation/dispatcher/runs/{run_id}/analyze` | `app.lab` | `analyze_dispatcher_run` | oui | `back-python/app/lab/router.py:524` |
| POST | `/evaluation/dispatcher/runs/{run_id}/cancel` | `app.lab` | `cancel_dispatcher_run` | oui | `back-python/app/lab/router.py:537` |
| GET | `/evaluation/executor-prompts/defaults` | `app.lab` | `read_executor_prompt_defaults` | oui | `back-python/app/lab/router.py:552` |
| GET | `/evaluation/mechanisms` | `app.lab` | `read_mechanisms` | oui | `back-python/app/lab/router.py:558` |
| PATCH | `/evaluation/memory_extraction/datasets/{dataset_id}/configuration` | `app.lab` | `update_memory_extraction_dataset_configuration` | oui | `back-python/app/lab/router.py:659` |
| GET | `/evaluation/memory_extraction/prompt-default` | `app.lab` | `read_memory_extraction_prompt_default` | oui | `back-python/app/lab/router.py:342` |
| PATCH | `/evaluation/planner/datasets/{dataset_id}/configuration` | `app.lab` | `update_planner_dataset_configuration` | oui | `back-python/app/lab/router.py:678` |
| GET | `/evaluation/planner/prompt-default` | `app.lab` | `read_planner_prompt_default` | oui | `back-python/app/lab/router.py:351` |
| POST | `/evaluation/topic-classification/datasets/{dataset_id}/cases/from-message-range` | `app.lab` | `import_topic_messages` | oui | `back-python/app/lab/router.py:621` |
| PATCH | `/evaluation/topic-classification/datasets/{dataset_id}/configuration` | `app.lab` | `update_topic_dataset_configuration` | oui | `back-python/app/lab/router.py:640` |
| GET | `/evaluation/topic-classification/message-agents` | `app.lab` | `read_topic_message_agents` | oui | `back-python/app/lab/router.py:567` |
| GET | `/evaluation/topic-classification/message-people` | `app.lab` | `read_topic_message_people` | oui | `back-python/app/lab/router.py:577` |
| GET | `/evaluation/topic-classification/message-preview` | `app.lab` | `preview_topic_messages` | oui | `back-python/app/lab/router.py:591` |
| GET | `/evaluation/work` | `app.lab` | `read_lab_work_items` | oui | `back-python/app/lab/router.py:242` |
| POST | `/evaluation/work` | `app.lab` | `add_lab_work` | oui | `back-python/app/lab/router.py:253` |
| DELETE | `/evaluation/work/{work_id}` | `app.lab` | `remove_lab_work` | oui | `back-python/app/lab/router.py:268` |
| POST | `/evaluation/work/{work_id}/analyze` | `app.lab` | `analyze_work` | oui | `back-python/app/lab/router.py:292` |
| GET | `/evaluation/work/{work_id}/diagnoses` | `app.lab` | `read_work_diagnoses` | oui | `back-python/app/lab/router.py:279` |
| GET | `/evaluation/{mechanism}/candidates` | `app.lab` | `read_mechanism_candidates` | oui | `back-python/app/lab/router.py:790` |
| DELETE | `/evaluation/{mechanism}/cases/{case_id}` | `app.lab` | `delete_mechanism_case` | oui | `back-python/app/lab/router.py:912` |
| PATCH | `/evaluation/{mechanism}/cases/{case_id}` | `app.lab` | `update_mechanism_case` | oui | `back-python/app/lab/router.py:894` |
| POST | `/evaluation/{mechanism}/cases/{case_id}/duplicate` | `app.lab` | `duplicate_mechanism_case` | oui | `back-python/app/lab/router.py:926` |
| POST | `/evaluation/{mechanism}/cases/{case_id}/generate-expected` | `app.lab` | `generate_mechanism_expected` | oui | `back-python/app/lab/router.py:968` |
| POST | `/evaluation/{mechanism}/cases/{case_id}/restore-source` | `app.lab` | `restore_mechanism_case` | oui | `back-python/app/lab/router.py:943` |
| GET | `/evaluation/{mechanism}/datasets` | `app.lab` | `read_mechanism_datasets` | oui | `back-python/app/lab/router.py:697` |
| POST | `/evaluation/{mechanism}/datasets` | `app.lab` | `create_mechanism_dataset` | oui | `back-python/app/lab/router.py:712` |
| POST | `/evaluation/{mechanism}/datasets/synthetic` | `app.lab` | `generate_synthetic_dataset` | oui | `back-python/app/lab/router.py:128` |
| DELETE | `/evaluation/{mechanism}/datasets/{dataset_id}` | `app.lab` | `delete_mechanism_dataset` | oui | `back-python/app/lab/router.py:741` |
| PATCH | `/evaluation/{mechanism}/datasets/{dataset_id}` | `app.lab` | `update_mechanism_dataset` | oui | `back-python/app/lab/router.py:723` |
| GET | `/evaluation/{mechanism}/datasets/{dataset_id}/cases` | `app.lab` | `read_mechanism_cases` | oui | `back-python/app/lab/router.py:754` |
| POST | `/evaluation/{mechanism}/datasets/{dataset_id}/cases` | `app.lab` | `create_mechanism_case` | oui | `back-python/app/lab/router.py:772` |
| POST | `/evaluation/{mechanism}/datasets/{dataset_id}/cases/from-execution` | `app.lab` | `import_executor_execution_case` | oui | `back-python/app/lab/router.py:868` |
| POST | `/evaluation/{mechanism}/datasets/{dataset_id}/cases/from-source` | `app.lab` | `import_mechanism_case` | oui | `back-python/app/lab/router.py:813` |
| POST | `/evaluation/{mechanism}/datasets/{dataset_id}/cases/from-work` | `app.lab` | `import_mechanism_work_case` | oui | `back-python/app/lab/router.py:843` |
| POST | `/evaluation/{mechanism}/datasets/{dataset_id}/preview` | `app.lab` | `preview_lab_input` | oui | `back-python/app/lab/router.py:169` |
| GET | `/evaluation/{mechanism}/datasets/{dataset_id}/runs` | `app.lab` | `read_mechanism_runs` | oui | `back-python/app/lab/router.py:1011` |
| POST | `/evaluation/{mechanism}/datasets/{dataset_id}/runs` | `app.lab` | `start_mechanism_run` | oui | `back-python/app/lab/router.py:990` |
| GET | `/evaluation/{mechanism}/runs/compare` | `app.lab` | `compare_benchmarks` | oui | `back-python/app/lab/router.py:94` |
| DELETE | `/evaluation/{mechanism}/runs/{run_id}` | `app.lab` | `delete_mechanism_run` | oui | `back-python/app/lab/router.py:1039` |
| GET | `/evaluation/{mechanism}/runs/{run_id}` | `app.lab` | `read_mechanism_run` | oui | `back-python/app/lab/router.py:1027` |
| POST | `/evaluation/{mechanism}/runs/{run_id}/analyze` | `app.lab` | `analyze_mechanism_run` | oui | `back-python/app/lab/router.py:1053` |
| POST | `/evaluation/{mechanism}/runs/{run_id}/cancel` | `app.lab` | `cancel_mechanism_run` | oui | `back-python/app/lab/router.py:1071` |
| GET | `/evaluation/{mechanism}/runs/{run_id}/human-review` | `app.lab` | `read_human_review` | oui | `back-python/app/lab/router.py:143` |
| POST | `/evaluation/{mechanism}/runs/{run_id}/human-review` | `app.lab` | `submit_human_review` | oui | `back-python/app/lab/router.py:156` |
| GET | `/evaluation/{mechanism}/runs/{run_id}/judge-repeatability` | `app.lab` | `read_judge_repeatability` | oui | `back-python/app/lab/router.py:117` |
| POST | `/evaluation/{mechanism}/runs/{run_id}/rejudge` | `app.lab` | `rejudge_benchmark` | oui | `back-python/app/lab/router.py:182` |
| POST | `/evaluation/{mechanism}/runs/{run_id}/resume` | `app.lab` | `resume_benchmark` | oui | `back-python/app/lab/router.py:195` |
| GET | `/file-share/bridges` | `app.file_share` | `list_bridges` | oui | `back-python/app/file_share/router.py:92` |
| POST | `/file-share/files` | `app.file_share` | `create_managed_file` | oui | `back-python/app/file_share/router.py:32` |
| PATCH | `/file-share/files/{file_id}` | `app.file_share` | `rename_file` | oui | `back-python/app/file_share/router.py:44` |
| GET | `/file-share/files/{file_id}/content` | `app.file_share` | `read_managed_file` | oui | `back-python/app/file_share/router.py:58` |
| GET | `/file-share/files/{file_id}/thumbnail` | `app.file_share` | `read_managed_file_thumbnail` | oui | `back-python/app/file_share/router.py:77` |
| GET | `/file-share/indexing` | `app.file_share` | `read_indexing` | oui | `back-python/app/file_share/router.py:145` |
| POST | `/file-share/indexing` | `app.file_share` | `create_indexing` | oui | `back-python/app/file_share/router.py:152` |
| POST | `/file-share/indexing/repairs/retry` | `app.file_share` | `retry_index_repairs` | oui | `back-python/app/file_share/router.py:177` |
| POST | `/file-share/indexing/{run_id}/cancel` | `app.file_share` | `cancel_indexing` | oui | `back-python/app/file_share/router.py:167` |
| GET | `/file-share/items/{item_id}/resources` | `app.file_share` | `read_item_resources` | oui | `back-python/app/file_share/router.py:104` |
| GET | `/file-share/items/{item_id}/resources/{entry_id}/content` | `app.file_share` | `read_item_resource_content` | oui | `back-python/app/file_share/router.py:124` |
| GET | `/file-share/items/{item_id}/resources/{entry_id}/thumbnail` | `app.file_share` | `read_item_resource_thumbnail` | oui | `back-python/app/file_share/router.py:111` |
| WEBSOCKET | `/gateway/{identifier}/editor/{path:path}` | `app.code` | `editor_ws` | non | `back-python/app/code/gateway.py:214` |
| GET | `/gateway/{identifier}/launch` | `app.code` | `launch_page` | non | `back-python/app/code/gateway.py:47` |
| POST | `/gateway/{identifier}/launch` | `app.code` | `launch` | non | `back-python/app/code/gateway.py:71` |
| GET | `/goals` | `app.goal` | `read_goals` | oui | `back-python/app/goal/router.py:104` |
| POST | `/goals` | `app.goal` | `create_goal` | oui | `back-python/app/goal/router.py:272` |
| GET | `/goals/agenda` | `app.goal` | `read_agenda` | oui | `back-python/app/goal/router.py:215` |
| GET | `/goals/categories` | `app.goal` | `read_categories` | oui | `back-python/app/goal/router.py:134` |
| POST | `/goals/categories` | `app.goal` | `create_category` | oui | `back-python/app/goal/router.py:140` |
| DELETE | `/goals/categories/{category_id}` | `app.goal` | `delete_category` | oui | `back-python/app/goal/router.py:155` |
| PUT | `/goals/categories/{category_id}` | `app.goal` | `update_category` | oui | `back-python/app/goal/router.py:146` |
| GET | `/goals/process-options` | `app.goal` | `read_cycle_process_options` | oui | `back-python/app/goal/router.py:229` |
| GET | `/goals/referrers/messenger` | `app.goal` | `search_messenger_referrers` | oui | `back-python/app/goal/router.py:164` |
| GET | `/goals/runtime-status` | `app.goal` | `read_goal_runtime` | oui | `back-python/app/goal/router.py:179` |
| GET | `/goals/settings` | `app.goal` | `read_goal_settings` | oui | `back-python/app/goal/router.py:185` |
| PATCH | `/goals/settings` | `app.goal` | `update_goal_settings` | oui | `back-python/app/goal/router.py:191` |
| GET | `/goals/tree` | `app.goal` | `read_goal_tree` | oui | `back-python/app/goal/router.py:208` |
| DELETE | `/goals/{goal_id}` | `app.goal` | `delete_goal` | oui | `back-python/app/goal/router.py:364` |
| GET | `/goals/{goal_id}` | `app.goal` | `read_goal` | oui | `back-python/app/goal/router.py:239` |
| PUT | `/goals/{goal_id}` | `app.goal` | `update_goal` | oui | `back-python/app/goal/router.py:288` |
| POST | `/goals/{goal_id}/complete` | `app.goal` | `complete_goal` | oui | `back-python/app/goal/router.py:338` |
| GET | `/goals/{goal_id}/cycles` | `app.goal` | `read_goal_cycles` | oui | `back-python/app/goal/router.py:253` |
| POST | `/goals/{goal_id}/pause` | `app.goal` | `pause_goal` | oui | `back-python/app/goal/router.py:312` |
| POST | `/goals/{goal_id}/resume` | `app.goal` | `resume_goal` | oui | `back-python/app/goal/router.py:325` |
| POST | `/goals/{goal_id}/run-now` | `app.goal` | `run_goal_now` | oui | `back-python/app/goal/router.py:351` |
| DELETE | `/harnesses/agents/{id}` | `app.harnesses` | `select_internal_harness` | oui | `back-python/app/harnesses/router.py:234` |
| GET | `/harnesses/agents/{id}` | `app.harnesses` | `read_agent_harness` | oui | `back-python/app/harnesses/router.py:203` |
| PUT | `/harnesses/agents/{id}` | `app.harnesses` | `install_agent_harness` | oui | `back-python/app/harnesses/router.py:216` |
| GET | `/harnesses/agents/{id}/work-blockers` | `app.harnesses` | `harness_work_blockers` | oui | `back-python/app/harnesses/router.py:248` |
| POST | `/harnesses/agents/{id}/work-blockers/terminate-paused` | `app.harnesses` | `terminate_harness_paused_work_items` | oui | `back-python/app/harnesses/router.py:257` |
| GET | `/harnesses/catalog` | `app.harnesses` | `list_harness_catalogue` | oui | `back-python/app/harnesses/router.py:122` |
| POST | `/harnesses/catalog` | `app.harnesses` | `create_harness` | oui | `back-python/app/harnesses/router.py:134` |
| POST | `/harnesses/catalog/probe` | `app.harnesses` | `probe_harness` | oui | `back-python/app/harnesses/router.py:143` |
| DELETE | `/harnesses/catalog/{harness_id}` | `app.harnesses` | `delete_harness` | oui | `back-python/app/harnesses/router.py:184` |
| GET | `/harnesses/catalog/{harness_id}` | `app.harnesses` | `read_harness` | oui | `back-python/app/harnesses/router.py:152` |
| PUT | `/harnesses/catalog/{harness_id}` | `app.harnesses` | `update_harness` | oui | `back-python/app/harnesses/router.py:165` |
| GET | `/harnesses/execution-configurations` | `app.harnesses` | `read_execution_configurations` | oui | `back-python/app/harnesses/router.py:53` |
| PUT | `/harnesses/execution-configurations/{provider_code}` | `app.harnesses` | `save_execution_configuration` | oui | `back-python/app/harnesses/router.py:59` |
| GET | `/harnesses/pipeline-options` | `app.harnesses` | `read_pipeline_options` | oui | `back-python/app/harnesses/router.py:46` |
| GET | `/harnesses/providers` | `app.harnesses` | `list_harness_providers` | oui | `back-python/app/harnesses/router.py:100` |
| GET | `/incidents` | `app.incident` | `read_incidents` | oui | `back-python/app/incident/router.py:40` |
| DELETE | `/incidents/cleanup` | `app.incident` | `cleanup_incidents` | oui | `back-python/app/incident/router.py:106` |
| GET | `/incidents/patterns` | `app.incident` | `read_patterns` | oui | `back-python/app/incident/router.py:66` |
| DELETE | `/incidents/patterns/{pattern_id}` | `app.incident` | `cleanup_pattern` | oui | `back-python/app/incident/router.py:115` |
| PATCH | `/incidents/patterns/{pattern_id}` | `app.incident` | `patch_pattern` | oui | `back-python/app/incident/router.py:132` |
| GET | `/incidents/recent` | `app.incident` | `read_recent_incidents` | oui | `back-python/app/incident/router.py:90` |
| GET | `/incidents/{incident_id}` | `app.incident` | `read_incident` | oui | `back-python/app/incident/router.py:123` |
| GET | `/internal/agents` | `app.process` | `native_execution_agents` | oui | `back-python/app/process/native_router.py:270` |
| POST | `/internal/call-targets` | `app.process` | `native_call_targets` | oui | `back-python/app/process/native_router.py:263` |
| GET | `/internal/decision-models` | `app.process` | `native_decision_models` | oui | `back-python/app/process/native_router.py:165` |
| GET | `/internal/definitions` | `app.process` | `native_list_definitions` | oui | `back-python/app/process/native_router.py:277` |
| POST | `/internal/definitions` | `app.process` | `native_create_definition` | oui | `back-python/app/process/native_router.py:284` |
| GET | `/internal/definitions/{code}` | `app.process` | `native_read_definition` | oui | `back-python/app/process/native_router.py:299` |
| PUT | `/internal/definitions/{code}` | `app.process` | `native_update_definition` | oui | `back-python/app/process/native_router.py:354` |
| POST | `/internal/definitions/{code}/archive` | `app.process` | `native_archive_definition` | oui | `back-python/app/process/native_router.py:408` |
| GET | `/internal/definitions/{code}/collaborations` | `app.process` | `native_read_collaborations` | oui | `back-python/app/process/native_router.py:306` |
| PATCH | `/internal/definitions/{code}/collaborations/{identity}` | `app.process` | `native_update_collaboration` | oui | `back-python/app/process/native_router.py:313` |
| GET | `/internal/definitions/{code}/history` | `app.process` | `native_definition_history` | oui | `back-python/app/process/native_router.py:363` |
| DELETE | `/internal/definitions/{code}/history/{revision}` | `app.process` | `native_delete_revision` | oui | `back-python/app/process/native_router.py:385` |
| GET | `/internal/definitions/{code}/history/{revision}` | `app.process` | `native_history_detail` | oui | `back-python/app/process/native_router.py:370` |
| PATCH | `/internal/definitions/{code}/owner` | `app.process` | `native_transfer_owner` | oui | `back-python/app/process/native_router.py:320` |
| POST | `/internal/definitions/{code}/restore` | `app.process` | `native_restore_definition` | oui | `back-python/app/process/native_router.py:377` |
| POST | `/internal/definitions/{code}/runs` | `app.process` | `native_launch` | oui | `back-python/app/process/native_router.py:417` |
| GET | `/internal/definitions/{code}/sharing` | `app.process` | `native_sharing` | oui | `back-python/app/process/native_router.py:392` |
| PUT | `/internal/definitions/{code}/sharing` | `app.process` | `native_update_sharing` | oui | `back-python/app/process/native_router.py:400` |
| GET | `/internal/humans` | `app.process` | `native_human_options` | oui | `back-python/app/process/native_router.py:156` |
| GET | `/internal/llm-profiles` | `app.process` | `native_llm_profiles` | oui | `back-python/app/process/native_router.py:172` |
| GET | `/internal/owner-options` | `app.process` | `native_owner_options` | oui | `back-python/app/process/native_router.py:189` |
| GET | `/internal/resource-options` | `app.process` | `native_resource_options` | oui | `back-python/app/process/native_router.py:341` |
| GET | `/internal/resource-preview` | `app.process` | `native_resource_preview` | oui | `back-python/app/process/native_router.py:328` |
| GET | `/internal/runs` | `app.process` | `native_run_list` | oui | `back-python/app/process/native_router.py:429` |
| GET | `/internal/runs/{identity}` | `app.process` | `native_inspect_run` | oui | `back-python/app/process/native_router.py:437` |
| GET | `/internal/runs/{identity}/activities/{node_key}` | `app.process` | `native_activity_occurrences` | oui | `back-python/app/process/native_router.py:564` |
| POST | `/internal/runs/{identity}/cancel` | `app.process` | `native_cancel` | oui | `back-python/app/process/native_router.py:601` |
| GET | `/internal/runs/{identity}/children` | `app.process` | `native_run_children` | oui | `back-python/app/process/native_router.py:572` |
| POST | `/internal/runs/{identity}/control` | `app.process` | `native_control` | oui | `back-python/app/process/native_router.py:586` |
| POST | `/internal/runs/{identity}/events` | `app.process` | `native_signal` | oui | `back-python/app/process/native_router.py:594` |
| GET | `/internal/runs/{identity}/files/{file_id}` | `app.process` | `native_run_file` | oui | `back-python/app/process/native_router.py:482` |
| PATCH | `/internal/runs/{identity}/files/{file_id}` | `app.process` | `native_rename_run_file` | oui | `back-python/app/process/native_router.py:474` |
| PATCH | `/internal/runs/{identity}/inputs` | `app.process` | `native_contribute_inputs` | oui | `back-python/app/process/native_router.py:456` |
| GET | `/internal/runs/{identity}/inputs/provenance` | `app.process` | `native_input_provenance` | oui | `back-python/app/process/native_router.py:507` |
| POST | `/internal/runs/{identity}/inputs/{name}/file` | `app.process` | `native_upload_input` | oui | `back-python/app/process/native_router.py:465` |
| GET | `/internal/runs/{identity}/metrics` | `app.process` | `native_metrics` | oui | `back-python/app/process/native_router.py:579` |
| GET | `/internal/runs/{identity}/nodes/{node_identity}` | `app.process` | `native_inspect_node` | oui | `back-python/app/process/native_router.py:449` |
| POST | `/internal/runs/{identity}/retry` | `app.process` | `native_retry` | oui | `back-python/app/process/native_router.py:617` |
| GET | `/internal/runs/{identity}/variables/content` | `app.process` | `native_variable_content` | oui | `back-python/app/process/native_router.py:543` |
| GET | `/internal/runs/{identity}/variables/history` | `app.process` | `native_variable_history` | oui | `back-python/app/process/native_router.py:520` |
| GET | `/internal/runs/{identity}/variables/resource` | `app.process` | `native_variable_resource` | oui | `back-python/app/process/native_router.py:495` |
| GET | `/internal/runs/{identity}/variables/thumbnail` | `app.process` | `native_variable_thumbnail` | oui | `back-python/app/process/native_router.py:529` |
| GET | `/internal/sharing-options` | `app.process` | `native_sharing_options` | oui | `back-python/app/process/native_router.py:178` |
| POST | `/internal/simulate` | `app.process` | `native_simulate_definition` | oui | `back-python/app/process/native_router.py:237` |
| POST | `/internal/validate` | `app.process` | `native_validate_definition` | oui | `back-python/app/process/native_router.py:198` |
| POST | `/janus/openai/chat/completions` | `app.agent` | `janus_chat_completions` | oui | `back-python/app/agent/openai_router.py:179` |
| GET | `/janus/openai/models` | `app.agent` | `get_janus_models` | oui | `back-python/app/agent/openai_router.py:163` |
| POST | `/llm-budget/grants/{user_id}` | `app.llm` | `grant_credit` | oui | `back-python/app/llm/budget_router.py:227` |
| GET | `/llm-budget/managed` | `app.llm` | `managed_budgets` | oui | `back-python/app/llm/budget_router.py:120` |
| GET | `/llm-budget/me` | `app.llm` | `my_budget` | oui | `back-python/app/llm/budget_router.py:109` |
| PUT | `/llm-budget/policies/{user_id}` | `app.llm` | `set_policy` | oui | `back-python/app/llm/budget_router.py:149` |
| POST | `/llm-budget/requests` | `app.llm` | `request_credit` | oui | `back-python/app/llm/budget_router.py:171` |
| POST | `/llm-budget/requests/{request_id}/review` | `app.llm` | `review_request` | oui | `back-python/app/llm/budget_router.py:236` |
| GET | `/llm-calls` | `app.llm` | `read_calls` | oui | `back-python/app/llm/call_router.py:484` |
| DELETE | `/llm-calls/cleanup` | `app.llm` | `cleanup_calls` | oui | `back-python/app/llm/call_router.py:560` |
| GET | `/llm-calls/history` | `app.llm` | `read_call_history` | oui | `back-python/app/llm/call_router.py:531` |
| GET | `/llm-calls/retention/preview` | `app.llm` | `preview_call_retention` | oui | `back-python/app/llm/call_router.py:569` |
| GET | `/llm-calls/running` | `app.llm` | `read_running_calls` | oui | `back-python/app/llm/call_router.py:511` |
| DELETE | `/llm-calls/{call_id}` | `app.llm` | `delete_call` | oui | `back-python/app/llm/call_router.py:593` |
| GET | `/llm-calls/{call_id}` | `app.llm` | `read_call` | oui | `back-python/app/llm/call_router.py:612` |
| POST | `/llm-calls/{call_id}/stop` | `app.llm` | `stop_llm_call` | oui | `back-python/app/llm/call_router.py:578` |
| GET | `/llm-profiles` | `app.llm` | `list_profiles` | oui | `back-python/app/llm/profile_router.py:68` |
| POST | `/llm-profiles` | `app.llm` | `create_profile` | oui | `back-python/app/llm/profile_router.py:101` |
| PUT | `/llm-profiles/default-fallback` | `app.llm` | `set_default_fallback_profile` | oui | `back-python/app/llm/profile_router.py:80` |
| DELETE | `/llm-profiles/{profile_id}` | `app.llm` | `delete_profile` | oui | `back-python/app/llm/profile_router.py:132` |
| GET | `/llm-profiles/{profile_id}` | `app.llm` | `get_profile` | oui | `back-python/app/llm/profile_router.py:91` |
| PUT | `/llm-profiles/{profile_id}` | `app.llm` | `update_profile` | oui | `back-python/app/llm/profile_router.py:113` |
| POST | `/llm-profiles/{profile_id}/use` | `app.llm` | `use_profile` | oui | `back-python/app/llm/profile_router.py:147` |
| GET | `/llm-providers` | `app.llm` | `list_providers` | oui | `back-python/app/llm/provider_router.py:276` |
| POST | `/llm-providers` | `app.llm` | `create_provider` | oui | `back-python/app/llm/provider_router.py:284` |
| GET | `/llm-providers/catalog` | `app.llm` | `get_provider_catalog` | oui | `back-python/app/llm/provider_router.py:300` |
| PUT | `/llm-providers/catalog/openai-codex/concurrency` | `app.llm` | `set_chatgpt_concurrency` | oui | `back-python/app/llm/provider_router.py:312` |
| PUT | `/llm-providers/catalog/{catalog_code}` | `app.llm` | `configure_catalog_provider` | oui | `back-python/app/llm/provider_router.py:353` |
| GET | `/llm-providers/catalog/{catalog_code}/resources` | `app.llm` | `list_catalog_resources` | oui | `back-python/app/llm/provider_router.py:319` |
| POST | `/llm-providers/fetch-pricing` | `app.llm` | `fetch_pricing` | oui | `back-python/app/llm/provider_router.py:169` |
| GET | `/llm-providers/llms` | `app.llm` | `list_llms` | oui | `back-python/app/llm/provider_router.py:130` |
| POST | `/llm-providers/llms` | `app.llm` | `create_llm` | oui | `back-python/app/llm/provider_router.py:142` |
| DELETE | `/llm-providers/llms/{llm_id}` | `app.llm` | `delete_llm` | oui | `back-python/app/llm/provider_router.py:257` |
| GET | `/llm-providers/llms/{llm_id}` | `app.llm` | `get_llm` | oui | `back-python/app/llm/provider_router.py:209` |
| PUT | `/llm-providers/llms/{llm_id}` | `app.llm` | `update_llm` | oui | `back-python/app/llm/provider_router.py:224` |
| POST | `/llm-providers/test` | `app.llm` | `test_provider_connection` | oui | `back-python/app/llm/provider_router.py:372` |
| DELETE | `/llm-providers/{provider_id}` | `app.llm` | `delete_provider` | oui | `back-python/app/llm/provider_router.py:575` |
| GET | `/llm-providers/{provider_id}` | `app.llm` | `get_provider` | oui | `back-python/app/llm/provider_router.py:530` |
| PUT | `/llm-providers/{provider_id}` | `app.llm` | `update_provider` | oui | `back-python/app/llm/provider_router.py:549` |
| GET | `/llm-providers/{provider_id}/models` | `app.llm` | `list_provider_models` | oui | `back-python/app/llm/provider_router.py:593` |
| POST | `/llm-providers/{provider_id}/models/delete` | `app.llm` | `delete_model` | oui | `back-python/app/llm/provider_router.py:767` |
| POST | `/llm-providers/{provider_id}/models/pull` | `app.llm` | `pull_model` | oui | `back-python/app/llm/provider_router.py:728` |
| DELETE | `/llm-providers/{provider_id}/oauth` | `app.llm` | `disconnect_provider_authentication` | oui | `back-python/app/llm/provider_router.py:496` |
| POST | `/llm-providers/{provider_id}/oauth/device` | `app.llm` | `start_provider_device_login` | oui | `back-python/app/llm/provider_router.py:428` |
| POST | `/llm-providers/{provider_id}/oauth/device/poll` | `app.llm` | `poll_provider_device_login` | oui | `back-python/app/llm/provider_router.py:462` |
| GET | `/llm-providers/{provider_id}/quota` | `app.llm` | `get_provider_quota` | oui | `back-python/app/llm/provider_router.py:515` |
| GET | `/llm-providers/{provider_id}/resources` | `app.llm` | `list_provider_resources` | oui | `back-python/app/llm/provider_router.py:645` |
| GET | `/llm-providers/{provider_id}/transcription-models` | `app.llm` | `list_provider_transcription_models` | oui | `back-python/app/llm/provider_router.py:691` |
| POST | `/llm/anthropic/v1/messages` | `app.llm` | `anthropic_messages` | non | `back-python/app/llm/anthropic_router.py:286` |
| POST | `/llm/anthropic/v1/messages/count_tokens` | `app.llm` | `anthropic_count_tokens` | non | `back-python/app/llm/anthropic_router.py:249` |
| GET | `/llm/anthropic/v1/models` | `app.llm` | `anthropic_models` | non | `back-python/app/llm/anthropic_router.py:207` |
| GET | `/llm/me/chatgpt` | `app.llm` | `get_chatgpt_connection` | oui | `back-python/app/llm/personal_router.py:54` |
| PUT | `/llm/me/chatgpt` | `app.llm` | `configure_chatgpt_connection` | oui | `back-python/app/llm/personal_router.py:63` |
| GET | `/llm/me/native-voices` | `app.llm` | `get_native_voices` | oui | `back-python/app/llm/personal_router.py:190` |
| GET | `/llm/me/options` | `app.llm` | `get_options` | oui | `back-python/app/llm/personal_router.py:87` |
| GET | `/llm/me/preferences` | `app.llm` | `get_preferences` | oui | `back-python/app/llm/personal_router.py:48` |
| PUT | `/llm/me/preferences` | `app.llm` | `put_preferences` | oui | `back-python/app/llm/personal_router.py:78` |
| POST | `/llm/me/speech` | `app.llm` | `speech` | oui | `back-python/app/llm/personal_router.py:165` |
| POST | `/llm/me/transcription` | `app.llm` | `transcribe` | oui | `back-python/app/llm/personal_router.py:126` |
| POST | `/llm/openai/chat/completions` | `app.llm` | `llm_completion` | non | `back-python/app/llm/call_router.py:211` |
| POST | `/llm/openai/inferences` | `app.llm` | `create_inference` | non | `back-python/app/llm/call_router.py:122` |
| GET | `/llm/openai/inferences/{inference_id}` | `app.llm` | `get_inference` | non | `back-python/app/llm/call_router.py:148` |
| POST | `/llm/openai/inferences/{inference_id}/commands` | `app.llm` | `command_inference` | non | `back-python/app/llm/call_router.py:154` |
| GET | `/llm/openai/inferences/{inference_id}/events` | `app.llm` | `inference_events` | non | `back-python/app/llm/call_router.py:168` |
| GET | `/llm/openai/models` | `app.llm` | `llm_models` | non | `back-python/app/llm/call_router.py:191` |
| POST | `/llm/openai/responses` | `app.llm` | `llm_responses` | non | `back-python/app/llm/call_router.py:358` |
| POST | `/llm/openai/responses/compact` | `app.llm` | `llm_responses` | non | `back-python/app/llm/call_router.py:358` |
| GET | `/llm/openai/runs/{agent_run_id}/usage` | `app.llm` | `llm_run_usage` | non | `back-python/app/llm/call_router.py:466` |
| GET | `/llm/users/{user_id}/preferences` | `app.llm` | `get_user_preferences` | oui | `back-python/app/llm/personal_router.py:109` |
| PUT | `/llm/users/{user_id}/preferences` | `app.llm` | `put_user_preferences` | oui | `back-python/app/llm/personal_router.py:116` |
| GET | `/mail/approvers` | `bridge.mail` | `list_mail_approvers` | oui | `back-python/bridge/mail/router.py:172` |
| GET | `/mail/browser/message` | `bridge.mail` | `read_browser_message` | oui | `back-python/bridge/mail/router.py:39` |
| GET | `/mail/connections/{connection_id}/mailboxes` | `bridge.mail` | `list_connection_mailboxes` | oui | `back-python/bridge/mail/router.py:271` |
| POST | `/mail/connections/{connection_id}/test` | `bridge.mail` | `test_connection` | oui | `back-python/bridge/mail/router.py:245` |
| GET | `/mail/inbound` | `bridge.mail` | `list_inbound_mail` | oui | `back-python/bridge/mail/router.py:70` |
| GET | `/mail/inbound/{receipt_id}` | `bridge.mail` | `read_inbound_mail` | oui | `back-python/bridge/mail/router.py:87` |
| GET | `/mail/outbound` | `bridge.mail` | `list_outbound_mail` | oui | `back-python/bridge/mail/router.py:136` |
| GET | `/mail/outbound/agents` | `bridge.mail` | `list_outbound_mail_agents` | oui | `back-python/bridge/mail/router.py:159` |
| GET | `/mail/outbound/{delivery_id}` | `bridge.mail` | `read_outbound_mail` | oui | `back-python/bridge/mail/router.py:178` |
| POST | `/mail/outbound/{delivery_id}/approve` | `bridge.mail` | `approve_outbound_mail` | oui | `back-python/bridge/mail/router.py:195` |
| POST | `/mail/outbound/{delivery_id}/reject` | `bridge.mail` | `reject_outbound_mail` | oui | `back-python/bridge/mail/router.py:220` |
| GET | `/mail/status` | `bridge.mail` | `read_mail_status` | oui | `back-python/bridge/mail/router.py:125` |
| POST | `/media` | `app.file_share` | `prepare_media` | oui | `back-python/app/file_share/media_router.py:39` |
| DELETE | `/media/{identifier}` | `app.file_share` | `release_media` | oui | `back-python/app/file_share/media_router.py:117` |
| GET | `/memory/agenda` | `app.memory` | `read_memory_agenda` | oui | `back-python/app/memory/router.py:57` |
| POST | `/memory/browse` | `app.memory` | `browse_memory` | oui | `back-python/app/memory/router.py:308` |
| GET | `/memory/duplicates/preview` | `app.memory` | `estimate_memory_duplicates` | oui | `back-python/app/memory/router.py:236` |
| GET | `/memory/filter-options` | `app.memory` | `read_memory_filter_options` | oui | `back-python/app/memory/router.py:351` |
| GET | `/memory/findings` | `app.memory` | `list_memory_findings` | oui | `back-python/app/memory/router.py:258` |
| POST | `/memory/findings/{finding_id}/apply` | `app.memory` | `apply_memory_finding` | oui | `back-python/app/memory/router.py:277` |
| POST | `/memory/findings/{finding_id}/dismiss` | `app.memory` | `dismiss_memory_finding` | oui | `back-python/app/memory/router.py:295` |
| POST | `/memory/graph/expand` | `app.memory` | `expand_memory_graph_node` | oui | `back-python/app/memory/router.py:416` |
| POST | `/memory/graph/roots` | `app.memory` | `list_memory_graph_roots` | oui | `back-python/app/memory/router.py:379` |
| POST | `/memory/graph/state` | `app.memory` | `write_memory_graph_state` | oui | `back-python/app/memory/router.py:407` |
| POST | `/memory/graph/state/read` | `app.memory` | `read_memory_graph_state` | oui | `back-python/app/memory/router.py:398` |
| POST | `/memory/items` | `app.memory` | `create_memory_item` | oui | `back-python/app/memory/router.py:150` |
| DELETE | `/memory/items/{item_id}` | `app.memory` | `forget_memory_item` | oui | `back-python/app/memory/router.py:518` |
| GET | `/memory/items/{item_id}` | `app.memory` | `get_memory_item` | oui | `back-python/app/memory/router.py:447` |
| PUT | `/memory/items/{item_id}` | `app.memory` | `update_memory_item` | oui | `back-python/app/memory/router.py:495` |
| GET | `/memory/items/{item_id}/links` | `app.memory` | `list_memory_links` | oui | `back-python/app/memory/router.py:674` |
| GET | `/memory/items/{item_id}/revisions` | `app.memory` | `list_memory_revisions` | oui | `back-python/app/memory/router.py:480` |
| GET | `/memory/link-reconciliation` | `app.memory` | `read_link_reconciliation_status` | oui | `back-python/app/memory/router.py:189` |
| POST | `/memory/link-reconciliation` | `app.memory` | `launch_link_reconciliation` | oui | `back-python/app/memory/router.py:201` |
| POST | `/memory/links` | `app.memory` | `create_memory_link` | oui | `back-python/app/memory/router.py:656` |
| GET | `/memory/metrics` | `app.memory` | `read_memory_metrics` | oui | `back-python/app/memory/router.py:171` |
| POST | `/memory/recall` | `app.memory` | `recall_memory` | oui | `back-python/app/memory/router.py:367` |
| GET | `/memory/recent` | `app.memory` | `read_recent_memories` | oui | `back-python/app/memory/router.py:109` |
| GET | `/memory/retention/preview` | `app.memory` | `estimate_memory_retention` | oui | `back-python/app/memory/router.py:219` |
| POST | `/memory/search` | `app.memory` | `search_memory` | oui | `back-python/app/memory/router.py:339` |
| GET | `/memory/temporal/defaults` | `app.memory` | `temporal_defaults` | oui | `back-python/app/memory/router.py:72` |
| GET | `/messenger/bridges` | `app.messenger` | `list_messenger_bridges` | oui | `back-python/app/messenger/router.py:23` |
| GET | `/messenger/channels` | `app.messenger` | `list_enabled_messenger_channels` | oui | `back-python/app/messenger/router.py:73` |
| POST | `/messenger/configuration/test` | `app.messenger` | `test_messenger_configuration` | oui | `back-python/app/messenger/router.py:34` |
| GET | `/messenger/users` | `app.messenger` | `search_messenger_users` | oui | `back-python/app/messenger/router.py:46` |
| GET | `/metrics` | `app.process` | `read_metrics` | oui | `back-python/app/process/router.py:481` |
| POST | `/multimedia/callback/{run_id}/{token}` | `app.multimedia` | `acknowledge_callback` | non | `back-python/app/multimedia/router.py:57` |
| GET | `/multimedia/runs/{run_id}/deliveries` | `app.multimedia` | `list_deliveries` | oui | `back-python/app/multimedia/router.py:32` |
| POST | `/multimedia/runs/{run_id}/deliveries/{receipt_id}/resolve` | `app.multimedia` | `resolve_delivery` | oui | `back-python/app/multimedia/router.py:44` |
| GET | `/n8n/settings` | `bridge.n8n` | `read_settings` | oui | `back-python/bridge/n8n/router.py:14` |
| POST | `/n8n/test` | `bridge.n8n` | `check_connection` | oui | `back-python/bridge/n8n/router.py:20` |
| GET | `/onboarding/overview` | `app.onboarding` | `get_onboarding_overview` | oui | `back-python/app/onboarding/router.py:26` |
| GET | `/operations` | `app.process` | `read_process_operations` | oui | `back-python/app/process/router.py:155` |
| GET | `/params` | `core.params` | `read_params` | oui | `back-python/core/params/router.py:49` |
| PUT | `/params/{name}` | `core.params` | `update_param` | oui | `back-python/core/params/router.py:94` |
| GET | `/permissions` | `app.messenger` | `list_permissions` | oui | `back-python/app/messenger/permission_router.py:18` |
| DELETE | `/permissions/{permission_id}` | `app.messenger` | `delete_permission` | oui | `back-python/app/messenger/permission_router.py:67` |
| PUT | `/permissions/{permission_id}` | `app.messenger` | `change_permission` | oui | `back-python/app/messenger/permission_router.py:41` |
| POST | `/permissions/{permission_id}/answer` | `app.messenger` | `answer_request` | oui | `back-python/app/messenger/permission_router.py:54` |
| GET | `/plugins` | `app.plugin` | `list_plugins` | oui | `back-python/app/plugin/router.py:28` |
| GET | `/plugins/assets/{digest}/{code}.mjs` | `app.plugin` | `executable_asset` | non | `back-python/app/plugin/router.py:87` |
| GET | `/plugins/catalog` | `app.plugin` | `list_plugin_catalogue` | oui | `back-python/app/plugin/router.py:56` |
| GET | `/plugins/catalog/{digest}` | `app.plugin` | `download_plugin_catalogue_archive` | oui | `back-python/app/plugin/router.py:66` |
| POST | `/plugins/install` | `app.plugin` | `install_plugin` | oui | `back-python/app/plugin/router.py:41` |
| POST | `/plugins/preview` | `app.plugin` | `inspect_plugin` | oui | `back-python/app/plugin/router.py:34` |
| GET | `/plugins/{code}` | `app.plugin` | `get_plugin` | oui | `back-python/app/plugin/router.py:78` |
| GET | `/plugins/{code}/templates/{template_code}` | `app.plugin` | `download_plugin_data_template` | oui | `back-python/app/plugin/router.py:96` |
| POST | `/plugins/{code}/{version}/{operation}` | `app.plugin` | `change_plugin_state` | oui | `back-python/app/plugin/router.py:110` |
| POST | `/process-campaigns` | `app.lab` | `lab_process_campaign_start` | oui | `back-python/app/lab/process_evaluation_router.py:120` |
| POST | `/process-campaigns/datasets` | `app.lab` | `lab_process_dataset_create` | oui | `back-python/app/lab/process_evaluation_router.py:72` |
| POST | `/process-campaigns/datasets/generate` | `app.lab` | `lab_process_dataset_generate` | oui | `back-python/app/lab/process_evaluation_router.py:81` |
| GET | `/process-campaigns/datasets/{identity}` | `app.lab` | `lab_process_dataset_read` | oui | `back-python/app/lab/process_evaluation_router.py:92` |
| GET | `/process-campaigns/tests` | `app.lab` | `lab_process_editor_tests` | oui | `back-python/app/lab/process_evaluation_router.py:101` |
| POST | `/process-campaigns/tests` | `app.lab` | `lab_process_link_test` | oui | `back-python/app/lab/process_evaluation_router.py:111` |
| GET | `/process-campaigns/{identity}` | `app.lab` | `lab_process_campaign_get` | oui | `back-python/app/lab/process_evaluation_router.py:130` |
| POST | `/process-campaigns/{identity}/cancel` | `app.lab` | `lab_process_campaign_cancel` | oui | `back-python/app/lab/process_evaluation_router.py:139` |
| POST | `/profile/anthropic/v1/messages` | `app.llm` | `anthropic_messages` | non | `back-python/app/llm/anthropic_router.py:286` |
| POST | `/profile/anthropic/v1/messages/count_tokens` | `app.llm` | `anthropic_count_tokens` | non | `back-python/app/llm/anthropic_router.py:249` |
| GET | `/profile/anthropic/v1/models` | `app.llm` | `anthropic_models` | non | `back-python/app/llm/anthropic_router.py:207` |
| POST | `/profile/decisions` | `app.llm` | `decisions` | non | `back-python/app/llm/profile_inference_router.py:55` |
| GET | `/profile/models` | `app.llm` | `models` | non | `back-python/app/llm/profile_inference_router.py:29` |
| POST | `/profile/openai/chat/completions` | `app.llm` | `llm_completion` | non | `back-python/app/llm/call_router.py:211` |
| POST | `/profile/openai/embeddings` | `app.llm` | `embeddings` | non | `back-python/app/llm/profile_inference_router.py:36` |
| GET | `/profile/openai/models` | `app.llm` | `llm_models` | non | `back-python/app/llm/call_router.py:191` |
| POST | `/profile/openai/responses` | `app.llm` | `llm_responses` | non | `back-python/app/llm/call_router.py:358` |
| POST | `/profile/openai/responses/compact` | `app.llm` | `llm_responses` | non | `back-python/app/llm/call_router.py:358` |
| GET | `/retention/preview` | `app.process` | `preview_retention` | oui | `back-python/app/process/router.py:120` |
| GET | `/runs` | `app.process` | `read_runs` | oui | `back-python/app/process/router.py:286` |
| POST | `/runs` | `app.process` | `create_run` | oui | `back-python/app/process/router.py:237` |
| DELETE | `/runs/{run_id}` | `app.process` | `delete_run` | oui | `back-python/app/process/router.py:341` |
| GET | `/runs/{run_id}` | `app.process` | `read_run` | oui | `back-python/app/process/router.py:331` |
| POST | `/runs/{run_id}/analyze` | `app.process` | `analyze_run` | oui | `back-python/app/process/router.py:368` |
| POST | `/runs/{run_id}/cancel` | `app.process` | `cancel_run` | oui | `back-python/app/process/router.py:378` |
| POST | `/runs/{run_id}/events` | `app.process` | `receive_event` | non | `back-python/app/process/router.py:411` |
| GET | `/runs/{run_id}/export` | `app.process` | `export_process_run` | oui | `back-python/app/process/router.py:127` |
| GET | `/runs/{run_id}/files/{file_id}` | `app.process` | `download_run_file` | non | `back-python/app/process/router.py:425` |
| POST | `/runs/{run_id}/refresh` | `app.process` | `refresh_run` | oui | `back-python/app/process/router.py:353` |
| POST | `/runs/{run_id}/retry` | `app.process` | `retry_run` | oui | `back-python/app/process/router.py:391` |
| POST | `/runtime-authorizations` | `app.services` | `request_action` | non | `back-python/app/services/runtime_authorization_router.py:47` |
| GET | `/runtime-authorizations/context` | `app.services` | `context_status` | non | `back-python/app/services/runtime_authorization_router.py:75` |
| POST | `/runtime-authorizations/receipt` | `app.services` | `action_receipt` | non | `back-python/app/services/runtime_authorization_router.py:96` |
| GET | `/runtime-authorizations/{identifier}` | `app.services` | `action_status` | non | `back-python/app/services/runtime_authorization_router.py:84` |
| GET | `/services` | `app.process` | `read_process_tools` | oui | `back-python/app/process/router.py:140` |
| GET | `/services` | `app.services` | `list_services` | oui | `back-python/app/services/router.py:110` |
| POST | `/services` | `app.services` | `create_service` | oui | `back-python/app/services/router.py:226` |
| GET | `/services/agents/{agent_id}/mcp-tools` | `app.services` | `list_agent_mcp_tools` | oui | `back-python/app/services/router.py:132` |
| GET | `/services/agents/{agent_id}/permissions` | `app.services` | `read_agent_permission_catalog` | oui | `back-python/app/services/router.py:141` |
| GET | `/services/capabilities` | `app.services` | `list_supported_capabilities` | oui | `back-python/app/services/router.py:62` |
| GET | `/services/catalog` | `app.services` | `service_catalogue` | oui | `back-python/app/services/router.py:50` |
| POST | `/services/catalog/refresh` | `app.services` | `refresh_service_catalogue` | oui | `back-python/app/services/router.py:56` |
| POST | `/services/import` | `app.services` | `import_service` | oui | `back-python/app/services/router.py:387` |
| POST | `/services/mcp-candidates` | `app.services` | `prepare_mcp_candidate` | oui | `back-python/app/services/router.py:72` |
| POST | `/services/test-mcp` | `app.services` | `test_mcp_connection` | oui | `back-python/app/services/router.py:154` |
| GET | `/services/tool-inventory` | `app.services` | `list_tool_inventory` | oui | `back-python/app/services/router.py:121` |
| GET | `/services/{service_code}/health` | `app.process` | `read_process_tool_health` | oui | `back-python/app/process/router.py:146` |
| DELETE | `/services/{service_id}` | `app.services` | `delete_service` | oui | `back-python/app/services/router.py:344` |
| GET | `/services/{service_id}` | `app.services` | `get_service` | oui | `back-python/app/services/router.py:174` |
| PUT | `/services/{service_id}` | `app.services` | `update_service` | oui | `back-python/app/services/router.py:242` |
| GET | `/services/{service_id}/conversation-tools` | `app.services` | `read_conversation_tools` | oui | `back-python/app/services/router.py:290` |
| PATCH | `/services/{service_id}/conversation-tools` | `app.services` | `update_conversation_tool` | oui | `back-python/app/services/router.py:316` |
| POST | `/services/{service_id}/conversation-tools/discover` | `app.services` | `discover_conversation_tools` | oui | `back-python/app/services/router.py:297` |
| GET | `/services/{service_id}/deletion-impact` | `app.services` | `service_deletion_impact` | oui | `back-python/app/services/router.py:332` |
| GET | `/services/{service_id}/export` | `app.services` | `export_service` | oui | `back-python/app/services/router.py:361` |
| POST | `/services/{service_id}/generate-skill` | `app.services` | `request_service_skill` | oui | `back-python/app/services/router.py:269` |
| GET | `/services/{service_id}/global-params` | `app.services` | `get_global_params` | oui | `back-python/app/services/router.py:186` |
| PUT | `/services/{service_id}/global-params` | `app.services` | `update_global_params` | oui | `back-python/app/services/router.py:203` |
| GET | `/skills` | `app.skill` | `list_skills` | oui | `back-python/app/skill/router.py:159` |
| POST | `/skills` | `app.skill` | `create_skill` | oui | `back-python/app/skill/router.py:422` |
| GET | `/skills/agents` | `app.skill` | `list_skill_agents` | oui | `back-python/app/skill/router.py:295` |
| GET | `/skills/authorizations` | `app.skill` | `list_skill_authorizations` | oui | `back-python/app/skill/router.py:310` |
| GET | `/skills/categories` | `app.skill` | `list_skill_categories` | oui | `back-python/app/skill/router.py:334` |
| POST | `/skills/categories` | `app.skill` | `create_skill_category` | oui | `back-python/app/skill/router.py:347` |
| DELETE | `/skills/categories/{category_id}` | `app.skill` | `delete_skill_category` | oui | `back-python/app/skill/router.py:377` |
| PUT | `/skills/categories/{category_id}` | `app.skill` | `update_skill_category` | oui | `back-python/app/skill/router.py:358` |
| PUT | `/skills/categories/{category_id}/authorization/agents/{agent_id}` | `app.skill` | `update_category_authorization` | oui | `back-python/app/skill/router.py:394` |
| POST | `/skills/import` | `app.skill` | `import_skill` | oui | `back-python/app/skill/router.py:276` |
| GET | `/skills/personal` | `app.skill` | `list_personal_skills` | oui | `back-python/app/skill/router.py:165` |
| DELETE | `/skills/personal/{skill_id}` | `app.skill` | `delete_personal_skill` | oui | `back-python/app/skill/router.py:255` |
| GET | `/skills/personal/{skill_id}` | `app.skill` | `get_personal_skill` | oui | `back-python/app/skill/router.py:183` |
| PUT | `/skills/personal/{skill_id}` | `app.skill` | `rename_personal_skill` | oui | `back-python/app/skill/router.py:224` |
| GET | `/skills/personal/{skill_id}/content` | `app.skill` | `get_personal_skill_content` | oui | `back-python/app/skill/router.py:199` |
| PUT | `/skills/personal/{skill_id}/content` | `app.skill` | `write_personal_skill` | oui | `back-python/app/skill/router.py:213` |
| PUT | `/skills/personal/{skill_id}/enabled` | `app.skill` | `enable_personal_skill` | oui | `back-python/app/skill/router.py:233` |
| POST | `/skills/personal/{skill_id}/owner` | `app.skill` | `transfer_personal_skill` | oui | `back-python/app/skill/router.py:243` |
| POST | `/skills/rescan` | `app.skill` | `rescan_skills` | oui | `back-python/app/skill/router.py:264` |
| DELETE | `/skills/{skill_id}` | `app.skill` | `delete_skill` | oui | `back-python/app/skill/router.py:467` |
| GET | `/skills/{skill_id}` | `app.skill` | `get_skill` | oui | `back-python/app/skill/router.py:433` |
| PUT | `/skills/{skill_id}` | `app.skill` | `update_skill` | oui | `back-python/app/skill/router.py:439` |
| POST | `/skills/{skill_id}/assign-ownership` | `app.skill` | `assign_skill_ownership` | oui | `back-python/app/skill/router.py:114` |
| PUT | `/skills/{skill_id}/authorization/agents/{agent_id}` | `app.skill` | `update_agent_authorization` | oui | `back-python/app/skill/router.py:528` |
| PUT | `/skills/{skill_id}/authorization/global` | `app.skill` | `update_global_authorization` | oui | `back-python/app/skill/router.py:503` |
| PUT | `/skills/{skill_id}/category` | `app.skill` | `assign_skill_category` | oui | `back-python/app/skill/router.py:480` |
| GET | `/skills/{skill_id}/content` | `app.skill` | `read_skill_file` | oui | `back-python/app/skill/router.py:578` |
| GET | `/skills/{skill_id}/download` | `app.skill` | `download_skill` | oui | `back-python/app/skill/router.py:552` |
| PUT | `/skills/{skill_id}/enabled` | `app.skill` | `enable_generic_skill` | oui | `back-python/app/skill/router.py:455` |
| GET | `/skills/{skill_id}/file` | `app.skill` | `download_skill_file` | oui | `back-python/app/skill/router.py:590` |
| GET | `/skills/{skill_id}/files` | `app.skill` | `list_skill_files` | oui | `back-python/app/skill/router.py:568` |
| POST | `/skills/{skill_id}/release-ownership` | `app.skill` | `release_skill_ownership` | oui | `back-python/app/skill/router.py:95` |
| GET | `/teams` | `core.team` | `list_teams` | oui | `back-python/core/team/router.py:14` |
| POST | `/teams` | `core.team` | `create_team` | oui | `back-python/core/team/router.py:33` |
| GET | `/teams/human-selection` | `core.team` | `human_selection` | oui | `back-python/core/team/router.py:27` |
| GET | `/teams/humans` | `core.team` | `search_humans` | oui | `back-python/core/team/router.py:20` |
| DELETE | `/teams/{team_id}` | `core.team` | `delete_team` | oui | `back-python/core/team/router.py:73` |
| PUT | `/teams/{team_id}` | `core.team` | `update_team` | oui | `back-python/core/team/router.py:46` |
| GET | `/teams/{team_id}/humans` | `core.team` | `team_humans` | oui | `back-python/core/team/router.py:94` |
| PUT | `/teams/{team_id}/humans/{user_id}` | `core.team` | `set_human_membership` | oui | `back-python/core/team/router.py:103` |
| PUT | `/teams/{team_id}/manager` | `core.team` | `assign_team_manager` | oui | `back-python/core/team/router.py:61` |
| PUT | `/teams/{team_id}/position` | `core.team` | `move_team` | oui | `back-python/core/team/router.py:84` |
| GET | `/topics` | `app.topic` | `read_topics` | oui | `back-python/app/topic/router.py:49` |
| POST | `/topics` | `app.topic` | `create_topic` | oui | `back-python/app/topic/router.py:106` |
| GET | `/topics/conversation` | `app.topic` | `read_conversation_topics` | oui | `back-python/app/topic/router.py:68` |
| GET | `/topics/document-library` | `app.topic` | `read_document_topics` | oui | `back-python/app/topic/router.py:113` |
| POST | `/topics/documents/classification-batch` | `app.topic` | `move_document_classifications` | oui | `back-python/app/topic/router.py:119` |
| PUT | `/topics/documents/{identity}/classification` | `app.topic` | `move_library_document` | oui | `back-python/app/topic/router.py:141` |
| GET | `/topics/keywords` | `app.topic` | `read_topic_keywords` | oui | `back-python/app/topic/router.py:83` |
| GET | `/topics/refs` | `app.topic` | `read_topic_refs` | oui | `back-python/app/topic/router.py:96` |
| PUT | `/topics/resources/{kind}/{identity}` | `app.topic` | `change_resource_topic` | oui | `back-python/app/topic/router.py:161` |
| DELETE | `/topics/{topic_id}` | `app.topic` | `delete_topic` | oui | `back-python/app/topic/router.py:274` |
| GET | `/topics/{topic_id}` | `app.topic` | `read_topic` | oui | `back-python/app/topic/router.py:282` |
| PUT | `/topics/{topic_id}` | `app.topic` | `update_topic` | oui | `back-python/app/topic/router.py:230` |
| GET | `/topics/{topic_id}/content` | `app.topic` | `read_topic_content` | oui | `back-python/app/topic/router.py:201` |
| GET | `/topics/{topic_id}/memories` | `app.topic` | `read_topic_memories` | oui | `back-python/app/topic/router.py:185` |
| POST | `/topics/{topic_id}/merge` | `app.topic` | `merge_topic` | oui | `back-python/app/topic/router.py:242` |
| POST | `/topics/{topic_id}/split` | `app.topic` | `split_topic` | oui | `back-python/app/topic/router.py:260` |
| GET | `/voice/conversations` | `app.voice` | `read_voice_conversations` | oui | `back-python/app/voice/router.py:31` |
| DELETE | `/voice/conversations/turns/{turn_id}` | `app.voice` | `delete_voice_conversation_turn` | oui | `back-python/app/voice/router.py:157` |
| GET | `/voice/conversations/turns/{turn_id}` | `app.voice` | `read_voice_conversation_turn` | oui | `back-python/app/voice/router.py:88` |
| GET | `/voice/conversations/turns/{turn_id}/dataset` | `app.voice` | `export_voice_conversation_turn` | oui | `back-python/app/voice/router.py:120` |
| GET | `/voice/conversations/turns/{turn_id}/deletion` | `app.voice` | `read_voice_turn_deletion` | oui | `back-python/app/voice/router.py:147` |
| POST | `/voice/conversations/turns/{turn_id}/force-hangup` | `app.voice` | `force_hangup_voice_conversation_turn` | oui | `back-python/app/voice/router.py:133` |
| PUT | `/voice/conversations/turns/{turn_id}/topic` | `app.voice` | `update_voice_conversation_turn_topic` | oui | `back-python/app/voice/router.py:98` |
| GET | `/voice/conversations/{conversation_id}` | `app.voice` | `read_voice_conversation` | oui | `back-python/app/voice/router.py:183` |
| GET | `/whatsapp/webhook` | `bridge.whatsapp` | `verify_webhook` | non | `back-python/bridge/whatsapp/router.py:81` |
| POST | `/whatsapp/webhook` | `bridge.whatsapp` | `receive_webhook` | non | `back-python/bridge/whatsapp/router.py:254` |
| GET | `/whatsapp/webhook/{service_id}` | `bridge.whatsapp` | `verify_tool_webhook` | non | `back-python/bridge/whatsapp/router.py:100` |
| POST | `/whatsapp/webhook/{service_id}` | `bridge.whatsapp` | `receive_tool_webhook` | non | `back-python/bridge/whatsapp/router.py:262` |
| GET | `/work` | `app.work` | `read_work_items` | oui | `back-python/app/work/router.py:61` |
| POST | `/work` | `app.work` | `create_work` | oui | `back-python/app/work/router.py:193` |
| GET | `/work/active` | `app.work` | `read_active_work_items` | oui | `back-python/app/work/router.py:131` |
| GET | `/work/active-agents` | `app.work` | `read_active_agents` | oui | `back-python/app/work/router.py:142` |
| POST | `/work/activity` | `app.work` | `read_work_activity` | oui | `back-python/app/work/router.py:149` |
| DELETE | `/work/cleanup` | `app.work` | `cleanup_work_items` | oui | `back-python/app/work/router.py:313` |
| GET | `/work/recent` | `app.work` | `read_recent_work_items` | oui | `back-python/app/work/router.py:81` |
| DELETE | `/work/{work_id}` | `app.work` | `delete_work` | oui | `back-python/app/work/router.py:323` |
| GET | `/work/{work_id}` | `app.work` | `read_work` | oui | `back-python/app/work/router.py:156` |
| PUT | `/work/{work_id}` | `app.work` | `update_work` | oui | `back-python/app/work/router.py:227` |
| GET | `/work/{work_id}/budget` | `app.work` | `read_work_budget` | oui | `back-python/app/work/router.py:176` |
| POST | `/work/{work_id}/cancel` | `app.work` | `cancel_work` | oui | `back-python/app/work/router.py:281` |
| GET | `/work/{work_id}/children` | `app.work` | `read_work_children` | oui | `back-python/app/work/router.py:403` |
| GET | `/work/{work_id}/costs` | `app.work` | `read_work_costs` | oui | `back-python/app/work/router.py:186` |
| POST | `/work/{work_id}/force-terminate` | `app.work` | `force_terminate_work` | oui | `back-python/app/work/router.py:296` |
| GET | `/work/{work_id}/full` | `app.work` | `read_work_full` | oui | `back-python/app/work/router.py:393` |
| POST | `/work/{work_id}/pause` | `app.work` | `pause_work` | oui | `back-python/app/work/router.py:354` |
| POST | `/work/{work_id}/recover-call` | `app.work` | `recover_work_call` | oui | `back-python/app/work/router.py:166` |
| POST | `/work/{work_id}/restore` | `app.work` | `restore_work` | oui | `back-python/app/work/router.py:340` |
| POST | `/work/{work_id}/resume` | `app.work` | `resume_work` | oui | `back-python/app/work/router.py:371` |
| POST | `/work/{work_id}/retry` | `app.work` | `retry_work` | oui | `back-python/app/work/router.py:247` |
| POST | `/work/{work_id}/run` | `app.work` | `run_work` | oui | `back-python/app/work/router.py:426` |
| POST | `/workflows/{workflow_id}/runs/{engine_run_id}/sync` | `app.process` | `sync_engine_run` | oui | `back-python/app/process/router.py:265` |
| WEBSOCKET | `/ws/onebot/{platform}/{user_id}` | `bridge.one_bot` | `onebot_endpoint` | non | `back-python/bridge/one_bot/router.py:162` |

## Modèles SQLAlchemy

| Table | Classe | Module | Historisée | Clés étrangères | Source |
|---|---|---|---:|---|---|
| `agent_groups` | `Team` | `core.team` | oui | `users.id` | `back-python/core/team/models.py:10` |
| `agent_harnesses` | `AgentHarness` | `app.harnesses` | non | `agents.id`, `harnesses.id` | `back-python/app/harnesses/models.py:69` |
| `agent_mcp_tokens` | `AgentMcpToken` | `app.mcp` | non | `agents.id` | `back-python/app/mcp/models.py:17` |
| `agent_skill_categories` | `AgentSkillCategory` | `app.skill` | non | `agents.id`, `skill_categories.id` | `back-python/app/skill/models.py:176` |
| `agent_skills` | `AgentSkill` | `app.skill` | non | `agents.id`, `skills.id` | `back-python/app/skill/models.py:147` |
| `agent_teams` | `AgentTeam` | `app.agent` | non | `agent_groups.id`, `agents.id` | `back-python/app/agent/models.py:17` |
| `agents` | `Agent` | `app.agent` | oui | `harnesses.id`, `llm_profiles.id`, `memory_items.id`, `titles.id`, `users.id` | `back-python/app/agent/models.py:37` |
| `assignments` | `Assignment` | `core.authorize` | oui | `roles.id`, `users.id` | `back-python/core/authorize/models.py:91` |
| `calendar_actions` | `CalendarAction` | `app.calendar` | oui | `calendar_events.id` | `back-python/app/calendar/models.py:124` |
| `calendar_event_exceptions` | `CalendarEventException` | `app.calendar` | non | `calendar_events.id` | `back-python/app/calendar/models.py:83` |
| `calendar_event_revisions` | `CalendarEventRevision` | `app.calendar` | non | `calendar_events.id`, `memory_items.id`, `process_definitions.id` | `back-python/app/calendar/models.py:182` |
| `calendar_events` | `CalendarEvent` | `app.calendar` | oui | `calendar_events.id`, `calendar_feeds.id`, `memory_items.id`, `process_definitions.id` | `back-python/app/calendar/models.py:50` |
| `calendar_feeds` | `CalendarFeed` | `app.calendar` | oui | `connections.id` | `back-python/app/calendar/models.py:12` |
| `calendar_occurrences` | `CalendarOccurrence` | `app.calendar` | non | `calendar_events.id`, `calendar_feeds.id` | `back-python/app/calendar/models.py:92` |
| `calendar_projection_windows` | `CalendarProjectionWindow` | `app.calendar` | non | `calendar_events.id` | `back-python/app/calendar/models.py:111` |
| `calendar_sync_operations` | `CalendarSyncOperation` | `app.calendar` | non | `calendar_events.id`, `calendar_feeds.id` | `back-python/app/calendar/models.py:141` |
| `calendar_sync_runs` | `CalendarSyncRun` | `app.calendar` | non | `calendar_feeds.id`, `calendar_sync_operations.id` | `back-python/app/calendar/models.py:164` |
| `calendar_triggers` | `CalendarTrigger` | `app.calendar` | non | `calendar_events.id`, `calendar_feeds.id`, `process_runs.id`, `work.id` | `back-python/app/calendar/models.py:195` |
| `chat_desktop_screen_requests` | `ChatDesktopScreenRequest` | `app.chat` | non | `chat_desktop_screen_sessions.id`, `conversation_rounds.id`, `messenger_rooms.id` | `back-python/app/chat/models.py:36` |
| `chat_desktop_screen_sessions` | `ChatDesktopScreenSession` | `app.chat` | non | `users.id` | `back-python/app/chat/models.py:25` |
| `chat_document_conversations` | `ChatDocumentConversation` | `app.chat` | non | `documents.id`, `messenger_rooms.id`, `users.id` | `back-python/app/chat/models.py:53` |
| `chat_draft_files` | `ChatDraftFile` | `app.chat` | non | `files.id`, `messenger_rooms.id`, `users.id` | `back-python/app/chat/models.py:234` |
| `chat_drafts` | `ChatDraft` | `app.chat` | non | `messenger_rooms.id`, `users.id` | `back-python/app/chat/models.py:219` |
| `chat_emoji_usages` | `ChatEmojiUsage` | `app.chat` | non | `users.id` | `back-python/app/chat/models.py:74` |
| `chat_push_deliveries` | `ChatPushDelivery` | `app.chat` | non | `chat_push_subscriptions.id`, `messenger_messages.id`, `messenger_rooms.id`, `users.id` | `back-python/app/chat/models.py:154` |
| `chat_push_subscriptions` | `ChatPushSubscription` | `app.chat` | non | `users.id` | `back-python/app/chat/models.py:111` |
| `code_conversation_links` | `CodeConversationLink` | `app.code` | non | `code_workspaces.id`, `messenger_rooms.id`, `work.id` | `back-python/app/code/models.py:44` |
| `code_display_requests` | `CodeDisplayRequest` | `app.code` | non | `code_workspaces.id`, `messenger_rooms.id`, `work.id` | `back-python/app/code/models.py:54` |
| `code_grants` | `CodeGrant` | `app.code` | non | `agents.id`, `code_workspaces.id`, `users.id` | `back-python/app/code/models.py:30` |
| `code_sessions` | `CodeSession` | `app.code` | non | `code_workspaces.id`, `roles.id`, `users.id` | `back-python/app/code/models.py:65` |
| `code_workspaces` | `CodeWorkspace` | `app.code` | non | `agents.id`, `connections.id`, `users.id` | `back-python/app/code/models.py:12` |
| `connection_function_state` | `ConnectionFunctionState` | `app.connection` | non | `connections.id` | `back-python/app/connection/models.py:55` |
| `connection_oauth` | `ConnectionOAuth` | `app.connection` | non | `connections.id` | `back-python/app/connection/models.py:110` |
| `connection_params` | `ConnectionParam` | `app.connection` | non | `connections.id` | `back-python/app/connection/models.py:36` |
| `connections` | `Connection` | `app.connection` | non | `agents.id`, `services.id` | `back-python/app/connection/models.py:7` |
| `console_exec_credentials` | `ConsoleExecCredential` | `app.console` | non | `connections.id` | `back-python/app/console/models.py:11` |
| `contact_discovery_jobs` | `ContactDiscoveryJob` | `app.contact` | oui | `agents.id`, `memory_items.id` | `back-python/app/contact/models.py:15` |
| `conversation_delivery_resolutions` | `ConversationDeliveryResolution` | `app.conversation` | non | `conversation_rounds.id`, `users.id` | `back-python/app/conversation/models.py:100` |
| `conversation_notification_resolutions` | `ConversationNotificationResolution` | `app.conversation` | non | `conversation_process_links.id`, `conversation_work_links.id`, `users.id` | `back-python/app/conversation/models.py:112` |
| `conversation_process_links` | `ConversationProcessLink` | `app.conversation` | non | `conversation_rounds.id`, `messenger_messages.id`, `process_runs.id` | `back-python/app/conversation/models.py:398` |
| `conversation_round_attempts` | `ConversationRoundAttempt` | `app.conversation` | non | `conversation_rounds.id` | `back-python/app/conversation/models.py:319` |
| `conversation_round_messages` | `ConversationRoundMessage` | `app.conversation` | non | `conversation_rounds.id`, `messenger_messages.id` | `back-python/app/conversation/models.py:259` |
| `conversation_rounds` | `ConversationRound` | `app.conversation` | non | `conversation_rounds.id`, `memory_items.id`, `messenger_rooms.id`, `topics.id`, `users.id`, `voice_sessions.id` | `back-python/app/conversation/models.py:131` |
| `conversation_work_links` | `ConversationWorkLink` | `app.conversation` | non | `conversation_rounds.id`, `messenger_messages.id`, `work.id` | `back-python/app/conversation/models.py:350` |
| `dataset_aliases` | `DatasetAlias` | `app.document` | non | `documents.id` | `back-python/app/document/data/models.py:103` |
| `dataset_app_consents` | `DatasetAppConsent` | `app.document` | oui | `documents.id`, `users.id` | `back-python/app/document/data/models.py:169` |
| `dataset_appearances` | `DatasetAppearance` | `app.document` | non | `documents.id`, `users.id` | `back-python/app/document/data/models.py:139` |
| `dataset_attachments` | `DatasetAttachment` | `app.document` | oui | `document_attachments.id`, `documents.id`, `files.id` | `back-python/app/document/data/models.py:114` |
| `dataset_grants` | `DatasetGrant` | `app.document` | non | `agent_groups.id`, `agents.id`, `documents.id`, `users.id` | `back-python/app/document/data/models.py:89` |
| `dataset_revisions` | `LegacyDatasetRevision` | `app.document` | non | `agents.id`, `datasets.id`, `document_revisions.id`, `users.id` | `back-python/app/document/data/models.py:47` |
| `dataset_search_chunks` | `DatasetSearchChunk` | `app.document` | non | `dataset_search_indexes.id` | `back-python/app/document/data/models.py:78` |
| `dataset_search_indexes` | `DatasetSearchIndex` | `app.document` | non | `documents.id` | `back-python/app/document/data/models.py:60` |
| `dataset_tag_assignments` | `DatasetTagAssignment` | `app.document` | non | `dataset_tags.id`, `documents.id` | `back-python/app/document/data/models.py:160` |
| `dataset_tags` | `DatasetTag` | `app.document` | oui | `dataset_tags.id`, `users.id` | `back-python/app/document/data/models.py:150` |
| `dataset_write_budgets` | `DatasetWriteBudget` | `app.document` | non | `documents.id`, `users.id` | `back-python/app/document/data/models.py:128` |
| `datasets` | `LegacyDataset` | `app.document` | oui | `agents.id`, `topics.id`, `users.id` | `back-python/app/document/data/models.py:15` |
| `dbadmin_action_revisions` | `DbAdminActionRevision` | `core.dbadmin` | non | `dbadmin_actions.key` | `back-python/core/dbadmin/models.py:86` |
| `dbadmin_actions` | `DbAdminActionRecord` | `core.dbadmin` | non | — | `back-python/core/dbadmin/models.py:59` |
| `dbadmin_issues` | `DbAdminIssueRecord` | `core.dbadmin` | non | `dbadmin_runs.id` | `back-python/core/dbadmin/models.py:36` |
| `dbadmin_runs` | `DbAdminRun` | `core.dbadmin` | non | — | `back-python/core/dbadmin/models.py:16` |
| `deep_events` | `DeepEvent` | `app.conversation` | non | `deep_submissions.id` | `back-python/app/conversation/models.py:88` |
| `deep_room_modes` | `DeepRoomMode` | `app.conversation` | non | `messenger_rooms.id` | `back-python/app/conversation/models.py:27` |
| `deep_sessions` | `DeepSession` | `app.conversation` | non | `agents.id`, `code_workspaces.id`, `messenger_rooms.id`, `users.id` | `back-python/app/conversation/models.py:34` |
| `deep_submissions` | `DeepSubmission` | `app.conversation` | non | `deep_sessions.id`, `deep_submissions.id`, `messenger_messages.id` | `back-python/app/conversation/models.py:61` |
| `desktop_mcp_relays` | `DesktopMcpRelay` | `app.services` | non | `services.id` | `back-python/app/services/desktop_relay_models.py:12` |
| `desktop_mcp_requests` | `DesktopMcpRequest` | `app.services` | non | `desktop_mcp_relays.id` | `back-python/app/services/desktop_relay_models.py:22` |
| `document_app_grants` | `DocumentAppGrant` | `app.document` | oui | `documents.id`, `users.id` | `back-python/app/document/models.py:116` |
| `document_app_write_budgets` | `DocumentAppWriteBudget` | `app.document` | non | `documents.id`, `users.id` | `back-python/app/document/models.py:133` |
| `document_attachments` | `DocumentAttachment` | `app.document` | non | `documents.id`, `memory_items.id` | `back-python/app/document/models.py:157` |
| `document_automation_jobs` | `DocumentAutomationJob` | `app.document` | non | — | `back-python/app/document/models.py:397` |
| `document_icons` | `DocumentIcon` | `app.document` | non | `documents.id`, `users.id` | `back-python/app/document/models.py:105` |
| `document_list_positions` | `DocumentListPosition` | `app.document` | non | `documents.id`, `users.id` | `back-python/app/document/models.py:145` |
| `document_nesting` | `DocumentNesting` | `app.document` | non | `documents.id`, `users.id` | `back-python/app/document/models.py:90` |
| `document_revisions` | `DocumentRevision` | `app.document` | non | `agents.id`, `document_revisions.id`, `documents.id`, `files.id`, `users.id`, `work.id` | `back-python/app/document/models.py:273` |
| `document_sharing_intents` | `DocumentSharingIntent` | `app.document` | non | `share_configs.id` | `back-python/app/document/models.py:35` |
| `document_sources` | `DocumentSource` | `app.document` | non | `conversation_rounds.id`, `documents.id`, `work.id` | `back-python/app/document/models.py:347` |
| `document_tag_assignments` | `DocumentTagAssignment` | `app.document` | non | `document_tags.id`, `documents.id` | `back-python/app/document/models.py:81` |
| `document_tag_icons` | `DocumentTagIcon` | `app.document` | oui | `users.id` | `back-python/app/document/models.py:71` |
| `document_tags` | `DocumentTag` | `app.document` | oui | `document_tags.id`, `memory_items.id`, `users.id` | `back-python/app/document/models.py:45` |
| `document_urls` | `DocumentURL` | `app.document` | non | `documents.id` | `back-python/app/document/models.py:262` |
| `documentation_passages` | `DocumentationPassage` | `app.documentation` | non | — | `back-python/app/documentation/models.py:12` |
| `documents` | `Document` | `app.document` | oui | `agents.id`, `files.id`, `topics.id`, `users.id` | `back-python/app/document/models.py:171` |
| `dream_monitoring` | `DreamMonitoring` | `app.dream` | non | — | `back-python/app/dream/models.py:27` |
| `dream_receipts` | `DreamReceipt` | `app.dream` | non | — | `back-python/app/dream/models.py:42` |
| `failure_incident_traces` | `FailureIncidentTrace` | `app.incident` | non | `failure_incidents.id` | `back-python/app/incident/models.py:172` |
| `failure_incidents` | `FailureIncident` | `app.incident` | non | `agents.id`, `conversation_rounds.id`, `failure_incidents.id`, `failure_patterns.id`, `llm_calls.id`, `process_runs.id`, `work.id`, `work_attempts.id` | `back-python/app/incident/models.py:81` |
| `failure_patterns` | `FailurePattern` | `app.incident` | non | — | `back-python/app/incident/models.py:27` |
| `file_aliases` | `FileAlias` | `core.storage` | non | `files.id` | `back-python/core/storage/models.py:35` |
| `file_catalog_entries` | `FileCatalogEntry` | `app.file_share` | non | `agents.id`, `connections.id`, `memory_urls.id` | `back-python/app/file_share/models.py:116` |
| `file_derivatives` | `StoredFileDerivative` | `core.storage` | non | `files.id` | `back-python/core/storage/models.py:45` |
| `file_index_runs` | `FileIndexRun` | `app.file_share` | non | `agents.id`, `connections.id` | `back-python/app/file_share/models.py:162` |
| `file_observation_repairs` | `FileObservationRepair` | `app.file_share` | non | `agents.id`, `connections.id` | `back-python/app/file_share/models.py:189` |
| `file_operation_memos` | `FileOperationMemo` | `app.file_share` | non | `agents.id` | `back-python/app/file_share/models.py:104` |
| `file_owners` | `ManagedFileOwner` | `app.file_share` | non | `agents.id`, `files.id` | `back-python/app/file_share/models.py:94` |
| `file_stores` | `FileStore` | `core.storage` | non | — | `back-python/core/storage/models.py:59` |
| `files` | `StoredFile` | `core.storage` | oui | — | `back-python/core/storage/models.py:14` |
| `goal_calendar_plans` | `GoalCalendarPlan` | `app.goal` | non | `goals.id` | `back-python/app/goal/models.py:381` |
| `goal_categories` | `GoalCategory` | `app.goal` | oui | — | `back-python/app/goal/models.py:76` |
| `goal_cycle_triggers` | `GoalCycleTrigger` | `app.goal` | non | `goal_cycles.id`, `goals.id` | `back-python/app/goal/models.py:419` |
| `goal_cycles` | `GoalCycle` | `app.goal` | non | `goal_cycles.id`, `goals.id`, `llms.id`, `memory_items.id`, `work.id` | `back-python/app/goal/models.py:243` |
| `goal_occurrences` | `GoalOccurrence` | `app.goal` | non | `goal_calendar_plans.id`, `goal_cycles.id`, `goals.id` | `back-python/app/goal/models.py:398` |
| `goals` | `Goal` | `app.goal` | oui | `agents.id`, `connections.id`, `documents.id`, `goal_categories.id`, `goals.id`, `memory_items.id`, `process_definitions.id`, `users.id` | `back-python/app/goal/models.py:86` |
| `harness_execution_configurations` | `HarnessExecutionConfiguration` | `app.harnesses` | oui | — | `back-python/app/harnesses/models.py:18` |
| `harnesses` | `Harness` | `app.harnesses` | oui | — | `back-python/app/harnesses/models.py:29` |
| `lab_agent_reviews` | `LabAgentReview` | `app.lab` | oui | `agents.id`, `lab_evaluation_run_cases.id`, `lab_judgment_campaigns.id`, `work.id` | `back-python/app/lab/models.py:428` |
| `lab_commands` | `LabCommand` | `app.lab` | oui | `agents.id`, `work.id` | `back-python/app/lab/models.py:414` |
| `lab_evaluation_cases` | `LabEvaluationCase` | `app.lab` | oui | `lab_evaluation_cases.id`, `lab_evaluation_datasets.id` | `back-python/app/lab/models.py:133` |
| `lab_evaluation_datasets` | `LabEvaluationDataset` | `app.lab` | oui | — | `back-python/app/lab/models.py:92` |
| `lab_evaluation_run_cases` | `LabEvaluationRunCase` | `app.lab` | oui | `lab_evaluation_cases.id`, `lab_evaluation_runs.id` | `back-python/app/lab/models.py:292` |
| `lab_evaluation_runs` | `LabEvaluationRun` | `app.lab` | oui | `agents.id`, `lab_evaluation_datasets.id`, `llms.id`, `work.id` | `back-python/app/lab/models.py:194` |
| `lab_human_reviews` | `LabHumanReview` | `app.lab` | oui | `lab_evaluation_run_cases.id`, `lab_judgment_campaigns.id`, `users.id` | `back-python/app/lab/models.py:392` |
| `lab_judgment_campaigns` | `LabJudgmentCampaign` | `app.lab` | oui | `lab_evaluation_runs.id`, `llms.id` | `back-python/app/lab/models.py:340` |
| `lab_judgment_results` | `LabJudgmentResult` | `app.lab` | oui | `lab_evaluation_run_cases.id`, `lab_judgment_campaigns.id` | `back-python/app/lab/models.py:367` |
| `lab_operation_results` | `LabOperationResult` | `app.lab` | oui | `lab_operations.id` | `back-python/app/lab/models.py:443` |
| `lab_operations` | `LabOperation` | `app.lab` | non | `agents.id`, `work.id` | `back-python/app/lab/operation_models.py:10` |
| `lab_process_campaigns` | `LabProcessCampaign` | `app.lab` | oui | `agents.id`, `datasets.id`, `documents.id`, `users.id` | `back-python/app/lab/process_evaluation_models.py:24` |
| `lab_process_cases` | `LabProcessCase` | `app.lab` | oui | `lab_process_campaigns.id`, `process_runs.id` | `back-python/app/lab/process_evaluation_models.py:45` |
| `lab_process_tests` | `LabProcessTest` | `app.lab` | non | `documents.id`, `process_definitions.id` | `back-python/app/lab/process_evaluation_models.py:14` |
| `lab_work_diagnoses` | `LabWorkDiagnosis` | `app.lab` | oui | `work.id` | `back-python/app/lab/models.py:46` |
| `lab_work_items` | `LabWork` | `app.lab` | non | `work.id` | `back-python/app/lab/models.py:30` |
| `llm_call_events` | `LLMCallEvent` | `app.llm` | non | `llm_calls.id`, `llm_inferences.id` | `back-python/app/llm/models.py:95` |
| `llm_calls` | `LLMCall` | `app.llm` | oui | `agents.id`, `conversation_rounds.id`, `deep_sessions.id`, `deep_submissions.id`, `llm_inference_attempts.id`, `llm_profiles.id`, `llms.id`, `multimedia_generations.id`, `process_runs.id`, `users.id`, `work.id`, `work_attempts.id` | `back-python/app/llm/models.py:132` |
| `llm_chatgpt_settings` | `LLMChatGPTSettings` | `app.llm` | non | — | `back-python/app/llm/provider_models.py:10` |
| `llm_credit_grants` | `InferenceCreditGrant` | `app.llm` | non | `llm_credit_requests.id`, `users.id` | `back-python/app/llm/budget_models.py:52` |
| `llm_credit_requests` | `InferenceCreditRequest` | `app.llm` | non | `users.id` | `back-python/app/llm/budget_models.py:32` |
| `llm_document_analyses` | `LLMDocumentAnalysis` | `app.llm` | non | `agents.id`, `work.id` | `back-python/app/llm/models.py:26` |
| `llm_inference_attempts` | `LLMInferenceAttempt` | `app.llm` | non | `llm_inferences.id` | `back-python/app/llm/models.py:66` |
| `llm_inference_commands` | `LLMInferenceCommand` | `app.llm` | non | `llm_inference_attempts.id`, `llm_inferences.id` | `back-python/app/llm/models.py:82` |
| `llm_inferences` | `LLMInference` | `app.llm` | non | `llm_inferences.id`, `users.id` | `back-python/app/llm/models.py:50` |
| `llm_profiles` | `LlmProfile` | `app.llm` | non | `llms.id` | `back-python/app/llm/profile_models.py:19` |
| `llm_provider_permits` | `LLMProviderPermit` | `app.llm` | non | `llm_calls.id`, `llm_providers.id` | `back-python/app/llm/models.py:122` |
| `llm_providers` | `LLMProvider` | `app.llm` | oui | `users.id` | `back-python/app/llm/provider_models.py:22` |
| `llm_user_budgets` | `InferenceBudget` | `app.llm` | non | `users.id` | `back-python/app/llm/budget_models.py:13` |
| `llms` | `LLM` | `app.llm` | oui | `llm_providers.id` | `back-python/app/llm/provider_models.py:156` |
| `mail_inbound_receipts` | `MailInboundReceipt` | `bridge.mail` | non | `agents.id`, `connections.id`, `service_action_authorizations.id` | `back-python/bridge/mail/models.py:138` |
| `mail_outbound_deliveries` | `MailOutboundDelivery` | `bridge.mail` | non | `agents.id`, `connections.id`, `service_action_authorizations.id`, `users.id` | `back-python/bridge/mail/models.py:28` |
| `memory_associations` | `MemoryAssociation` | `app.memory` | non | `memory_items.id` | `back-python/app/memory/models.py:980` |
| `memory_automation_jobs` | `MemoryAutomationJob` | `app.memory` | non | — | `back-python/app/memory/models.py:1162` |
| `memory_candidates` | `MemoryAcquisition` | `app.memory` | oui | `agents.id`, `memory_items.id`, `users.id` | `back-python/app/memory/models.py:892` |
| `memory_contact_identities` | `MemoryContactIdentity` | `app.memory` | non | `agents.id`, `memory_items.id`, `users.id` | `back-python/app/memory/models.py:698` |
| `memory_contact_items` | `MemoryContactItem` | `app.memory` | non | `agents.id`, `memory_items.id` | `back-python/app/memory/models.py:660` |
| `memory_context_edges` | `MemoryContextEdge` | `app.memory` | non | `memory_context_nodes.id`, `memory_items.id` | `back-python/app/memory/models.py:623` |
| `memory_context_nodes` | `MemoryContextNode` | `app.memory` | non | `agents.id` | `back-python/app/memory/models.py:568` |
| `memory_embedding_chunks` | `MemoryEmbeddingChunk` | `app.memory` | non | `memory_items.id` | `back-python/app/memory/models.py:1037` |
| `memory_embedding_manifests` | `MemoryEmbeddingManifest` | `app.memory` | non | `memory_items.id` | `back-python/app/memory/models.py:1014` |
| `memory_findings` | `MemoryFinding` | `app.memory` | non | `memory_items.id`, `users.id` | `back-python/app/memory/models.py:1091` |
| `memory_graph_positions` | `MemoryGraphPosition` | `app.memory` | non | `memory_graph_views.id` | `back-python/app/memory/models.py:57` |
| `memory_graph_views` | `MemoryGraphView` | `app.memory` | non | `agents.id`, `users.id` | `back-python/app/memory/models.py:43` |
| `memory_items` | `MemoryItem` | `app.memory` | oui | `agents.id`, `topics.id`, `users.id` | `back-python/app/memory/models.py:142` |
| `memory_links` | `MemoryLink` | `app.memory` | oui | `agents.id`, `memory_items.id` | `back-python/app/memory/models.py:516` |
| `memory_revisions` | `MemoryRevision` | `app.memory` | non | `agents.id`, `memory_items.id`, `work.id` | `back-python/app/memory/models.py:438` |
| `memory_sources` | `MemorySource` | `app.memory` | non | `conversation_rounds.id`, `memory_items.id`, `work.id` | `back-python/app/memory/models.py:842` |
| `memory_topic_contact_items` | `MemoryTopicContactItem` | `app.memory` | non | `memory_items.id`, `memory_topic_contact_scopes.id` | `back-python/app/memory/models.py:803` |
| `memory_topic_contact_scopes` | `MemoryTopicContactScope` | `app.memory` | non | `agents.id`, `memory_items.id` | `back-python/app/memory/models.py:762` |
| `memory_urls` | `MemoryURL` | `app.memory` | non | `memory_items.id` | `back-python/app/memory/models.py:498` |
| `memory_usages` | `MemoryUsage` | `app.memory` | non | `agents.id`, `memory_items.id`, `work.id` | `back-python/app/memory/models.py:945` |
| `messenger_files` | `File` | `app.messenger` | oui | `connections.id` | `back-python/app/messenger/models.py:448` |
| `messenger_interactions` | `Interaction` | `app.messenger` | non | `connections.id` | `back-python/app/messenger/models.py:194` |
| `messenger_listener_state` | `ListenerState` | `app.messenger` | non | `connections.id` | `back-python/app/messenger/models.py:504` |
| `messenger_message_files` | `Attachment` | `app.messenger` | non | `messenger_files.id`, `messenger_messages.id` | `back-python/app/messenger/models.py:485` |
| `messenger_messages` | `Message` | `app.messenger` | oui | `connections.id`, `memory_items.id`, `messenger_rooms.id`, `messenger_users.id`, `topics.id`, `users.id` | `back-python/app/messenger/models.py:263` |
| `messenger_room_users` | `RoomUser` | `app.messenger` | non | `messenger_messages.id`, `messenger_rooms.id`, `messenger_users.id` | `back-python/app/messenger/models.py:141` |
| `messenger_rooms` | `Room` | `app.messenger` | oui | `connections.id`, `topics.id` | `back-python/app/messenger/models.py:65` |
| `messenger_users` | `MessengerUser` | `app.messenger` | oui | `agents.id`, `services.id`, `users.id` | `back-python/app/messenger/models.py:98` |
| `multimedia_delivery_resolutions` | `MediaDeliveryResolution` | `app.multimedia` | non | `multimedia_output_receipts.id`, `users.id` | `back-python/app/multimedia/models.py:58` |
| `multimedia_generations` | `MediaGeneration` | `app.multimedia` | non | `agents.id`, `work.id` | `back-python/app/multimedia/models.py:15` |
| `multimedia_output_receipts` | `MediaOutputReceipt` | `app.multimedia` | non | `multimedia_generations.id` | `back-python/app/multimedia/models.py:40` |
| `params` | `Param` | `core.params` | non | — | `back-python/core/params/models.py:7` |
| `permission_decisions` | `PermissionDecision` | `app.messenger` | oui | `agents.id`, `messenger_interactions.id`, `users.id` | `back-python/app/messenger/models.py:243` |
| `plugin_development_samples` | `DevelopmentSampleState` | `app.plugin` | non | — | `back-python/app/plugin/models.py:48` |
| `plugin_events` | `PluginEvent` | `app.plugin` | non | `plugin_releases.id`, `users.id` | `back-python/app/plugin/models.py:34` |
| `plugin_releases` | `PluginRelease` | `app.plugin` | non | — | `back-python/app/plugin/models.py:13` |
| `privilege_list_defaults` | `PrivilegeListDefault` | `core.authorize` | non | — | `back-python/core/authorize/models.py:55` |
| `privilege_lists` | `PrivilegeList` | `core.authorize` | non | — | `back-python/core/authorize/models.py:42` |
| `privileges` | `Privilege` | `core.authorize` | non | `privilege_lists.id` | `back-python/core/authorize/models.py:23` |
| `process_definition_grants` | `ProcessDefinitionGrant` | `app.process` | non | `agent_groups.id`, `agents.id`, `process_definitions.id`, `users.id` | `back-python/app/process/models.py:76` |
| `process_definition_revisions` | `ProcessDefinitionRevision` | `app.process` | non | `agents.id`, `process_definitions.id` | `back-python/app/process/models.py:96` |
| `process_definitions` | `ProcessDefinition` | `app.process` | oui | `agents.id`, `documents.id`, `services.id`, `users.id` | `back-python/app/process/models.py:31` |
| `process_message_dispatches` | `ProcessMessageDispatch` | `app.process` | non | `process_node_runs.id`, `process_runs.id` | `back-python/app/process/models.py:312` |
| `process_node_attempts` | `ProcessNodeAttempt` | `app.process` | non | `process_node_runs.id`, `process_runs.id`, `work.id` | `back-python/app/process/models.py:376` |
| `process_node_runs` | `ProcessNodeRun` | `app.process` | non | `process_runs.id` | `back-python/app/process/models.py:276` |
| `process_parallel_start_groups` | `ProcessParallelStartGroup` | `app.process` | non | `process_definitions.id` | `back-python/app/process/models.py:114` |
| `process_run_events` | `ProcessRunEvent` | `app.process` | non | `process_runs.id` | `back-python/app/process/models.py:233` |
| `process_run_files` | `ProcessRunFile` | `app.process` | oui | `files.id`, `process_runs.id` | `back-python/app/process/models.py:217` |
| `process_runs` | `ProcessRun` | `app.process` | oui | `agents.id`, `process_definitions.id`, `process_node_attempts.id`, `process_runs.id`, `users.id`, `work.id` | `back-python/app/process/models.py:130` |
| `process_signal_deliveries` | `ProcessSignalDelivery` | `app.process` | non | `process_node_runs.id` | `back-python/app/process/models.py:335` |
| `process_signal_start_deliveries` | `ProcessSignalStartDelivery` | `app.process` | non | `process_definitions.id`, `process_node_runs.id`, `process_runs.id` | `back-python/app/process/models.py:356` |
| `process_start_jobs` | `ProcessStartJob` | `app.process` | non | `process_runs.id` | `back-python/app/process/models.py:255` |
| `process_variable_changes` | `ProcessVariableChange` | `app.process` | non | `process_node_runs.id`, `process_runs.id` | `back-python/app/process/models.py:297` |
| `project_tasks` | `ProjectTask` | `app.project` | non | — | `back-python/app/project/models.py:8` |
| `resource_index_contents` | `ResourceIndexContent` | `app.file_share` | non | `topics.id` | `back-python/app/file_share/models.py:19` |
| `resource_index_links` | `ResourceIndexLink` | `app.file_share` | non | `resource_index_sources.id` | `back-python/app/file_share/models.py:75` |
| `resource_index_passages` | `ResourceIndexPassage` | `app.file_share` | non | `resource_index_contents.id` | `back-python/app/file_share/models.py:55` |
| `resource_index_sources` | `ResourceIndexSource` | `app.file_share` | non | `resource_index_contents.id`, `topics.id` | `back-python/app/file_share/models.py:39` |
| `role_privileges` | `RolePrivilege` | `core.authorize` | non | `privileges.id`, `roles.id` | `back-python/core/authorize/models.py:12` |
| `roles` | `Role` | `core.authorize` | non | — | `back-python/core/authorize/models.py:65` |
| `runtime_action_permissions` | `RuntimeActionPermission` | `app.services` | non | `agents.id`, `users.id` | `back-python/app/services/authorization_models.py:74` |
| `runtime_run_grants` | `RuntimeRunGrant` | `app.services` | non | `agent_mcp_tokens.id`, `agents.id` | `back-python/app/services/authorization_models.py:92` |
| `service_action_authorizations` | `ActionAuthorization` | `app.services` | non | `agents.id`, `connections.id`, `messenger_interactions.id`, `runtime_action_permissions.id`, `runtime_run_grants.id`, `services.id`, `users.id` | `back-python/app/services/authorization_models.py:13` |
| `service_function_state` | `ServiceFunctionState` | `app.connection` | non | `services.id` | `back-python/app/connection/models.py:84` |
| `service_work_mcp_receipts` | `WorkMcpReceipt` | `app.services` | non | `agents.id`, `work.id` | `back-python/app/services/models.py:28` |
| `services` | `Service` | `app.services` | non | — | `back-python/app/services/models.py:42` |
| `share_configs` | `ShareConfig` | `app.share` | oui | — | `back-python/app/share/models.py:23` |
| `share_effective_access` | `ShareEffectiveAccess` | `app.share` | non | `agents.id`, `share_configs.id`, `users.id` | `back-python/app/share/models.py:72` |
| `share_grants` | `ShareGrant` | `app.share` | non | `agent_groups.id`, `agents.id`, `share_configs.id`, `users.id` | `back-python/app/share/models.py:46` |
| `skill_categories` | `SkillCategory` | `app.skill` | oui | — | `back-python/app/skill/models.py:31` |
| `skill_learning_evidences` | `SkillLearningEvidence` | `app.skill` | non | `skills.id` | `back-python/app/skill/models.py:206` |
| `skill_ownership_releases` | `SkillOwnershipRelease` | `app.skill` | non | `agents.id`, `skills.id`, `users.id` | `back-python/app/skill/models.py:126` |
| `skills` | `Skill` | `app.skill` | oui | `agents.id`, `skill_categories.id` | `back-python/app/skill/models.py:52` |
| `team_audit` | `TeamAudit` | `core.team` | oui | — | `back-python/core/team/models.py:29` |
| `team_users` | `TeamUser` | `core.team` | non | `agent_groups.id`, `users.id` | `back-python/core/team/models.py:20` |
| `titles` | `Title` | `app.agent` | non | — | `back-python/app/agent/models.py:27` |
| `tool_search_documents` | `ToolSearchDocument` | `app.services` | non | — | `back-python/app/services/models.py:100` |
| `topics` | `Topic` | `app.topic` | oui | `memory_items.id` | `back-python/app/topic/models.py:15` |
| `user_help_dismissals` | `UserHelpDismissal` | `core.user` | non | `users.id` | `back-python/core/user/models.py:86` |
| `user_llm_preferences` | `UserLlmPreferences` | `app.llm` | non | `llm_profiles.id`, `llms.id`, `users.id` | `back-python/app/llm/profile_models.py:120` |
| `user_refresh_sessions` | `UserRefreshSession` | `core.user` | non | `users.id` | `back-python/core/user/models.py:125` |
| `user_tokens` | `UserToken` | `core.user` | non | `users.id` | `back-python/core/user/models.py:98` |
| `users` | `User` | `core.user` | non | — | `back-python/core/user/models.py:13` |
| `voice_sessions` | `VoiceConversationSession` | `app.voice` | oui | `messenger_rooms.id`, `users.id` | `back-python/app/voice/models.py:59` |
| `voice_turn_deletions` | `VoiceTurnDeletion` | `app.voice` | non | `agents.id`, `voice_sessions.id` | `back-python/app/voice/models.py:93` |
| `work` | `Work` | `app.work` | oui | `agents.id`, `connections.id`, `goals.id`, `memory_items.id`, `messenger_messages.id`, `project_tasks.id`, `topics.id`, `users.id`, `work.id` | `back-python/app/work/models.py:84` |
| `work_amendments` | `WorkAmendment` | `app.work` | non | `work.id` | `back-python/app/work/models.py:268` |
| `work_attempts` | `WorkAttempt` | `app.work` | non | `work.id` | `back-python/app/work/models.py:301` |
| `work_file_link_repairs` | `WorkFileLinkRepair` | `app.work` | non | `work.id` | `back-python/app/work/models.py:255` |

## Outils MCP natifs

| Nom | Namespace | Module | Handler | Source |
|---|---|---|---|---|
| `topic_create` | `` | `app.topic` | `mcp_topic_create` | `back-python/app/topic/mcp.py:127` |
| `topic_item_move` | `` | `app.topic` | `mcp_topic_item_move` | `back-python/app/topic/mcp.py:182` |
| `topic_items_list` | `` | `app.topic` | `mcp_topic_items_list` | `back-python/app/topic/mcp.py:102` |
| `topic_list` | `` | `app.topic` | `mcp_topic_list` | `back-python/app/topic/mcp.py:66` |
| `topic_merge` | `` | `app.topic` | `mcp_topic_merge` | `back-python/app/topic/mcp.py:211` |
| `topic_split` | `` | `app.topic` | `mcp_topic_split` | `back-python/app/topic/mcp.py:232` |
| `topic_update` | `` | `app.topic` | `mcp_topic_update` | `back-python/app/topic/mcp.py:152` |
| `agent_avatar_delete` | `agent` | `app.agent` | `agent_avatar_delete` | `back-python/app/agent/mcp.py:162` |
| `agent_avatar_generate` | `agent` | `app.agent` | `agent_avatar_generate` | `back-python/app/agent/mcp.py:277` |
| `agent_avatar_set` | `agent` | `app.agent` | `agent_avatar_set` | `back-python/app/agent/mcp.py:252` |
| `agent_connection_create` | `agent` | `app.connection` | `agent_connection_create` | `back-python/app/connection/agent_admin_mcp.py:53` |
| `agent_connection_delete` | `agent` | `app.connection` | `agent_connection_delete` | `back-python/app/connection/agent_admin_mcp.py:68` |
| `agent_connection_function_list` | `agent` | `app.connection` | `agent_connection_function_list` | `back-python/app/connection/agent_admin_mcp.py:92` |
| `agent_connection_function_set` | `agent` | `app.connection` | `agent_connection_function_set` | `back-python/app/connection/agent_admin_mcp.py:103` |
| `agent_connection_get` | `agent` | `app.connection` | `agent_connection_get` | `back-python/app/connection/agent_admin_mcp.py:45` |
| `agent_connection_list` | `agent` | `app.connection` | `agent_connection_list` | `back-python/app/connection/agent_admin_mcp.py:36` |
| `agent_connection_param_delete` | `agent` | `app.connection` | `agent_connection_param_delete` | `back-python/app/connection/agent_admin_mcp.py:84` |
| `agent_connection_params_set` | `agent` | `app.connection` | `agent_connection_params_set` | `back-python/app/connection/agent_admin_mcp.py:76` |
| `agent_connection_update` | `agent` | `app.connection` | `agent_connection_update` | `back-python/app/connection/agent_admin_mcp.py:60` |
| `agent_create` | `agent` | `app.agent` | `agent_create` | `back-python/app/agent/mcp.py:111` |
| `agent_delete` | `agent` | `app.agent` | `agent_delete` | `back-python/app/agent/mcp.py:145` |
| `agent_get` | `agent` | `app.agent` | `get_agent` | `back-python/app/agent/mcp.py:52` |
| `agent_group_create` | `agent` | `app.agent` | `agent_group_create` | `back-python/app/agent/mcp.py:224` |
| `agent_group_delete` | `agent` | `app.agent` | `agent_group_delete` | `back-python/app/agent/mcp.py:242` |
| `agent_group_list` | `agent` | `app.agent` | `agent_group_list` | `back-python/app/agent/mcp.py:218` |
| `agent_group_update` | `agent` | `app.agent` | `agent_group_update` | `back-python/app/agent/mcp.py:230` |
| `agent_harness_blockers` | `agent` | `app.harnesses` | `agent_harness_blockers` | `back-python/app/harnesses/mcp.py:42` |
| `agent_harness_get` | `agent` | `app.harnesses` | `agent_harness_get` | `back-python/app/harnesses/mcp.py:15` |
| `agent_harness_reset` | `agent` | `app.harnesses` | `agent_harness_reset` | `back-python/app/harnesses/mcp.py:32` |
| `agent_harness_set` | `agent` | `app.harnesses` | `agent_harness_set` | `back-python/app/harnesses/mcp.py:22` |
| `agent_list` | `agent` | `app.agent` | `list_agents` | `back-python/app/agent/mcp.py:26` |
| `agent_options` | `agent` | `app.agent` | `agent_options` | `back-python/app/agent/mcp.py:156` |
| `agent_service_list` | `agent` | `app.connection` | `agent_service_list` | `back-python/app/connection/agent_admin_mcp.py:25` |
| `agent_team_list` | `agent` | `app.agent` | `agent_team_list` | `back-python/app/agent/mcp.py:170` |
| `agent_team_set` | `agent` | `app.agent` | `agent_team_set` | `back-python/app/agent/mcp.py:177` |
| `agent_title_create` | `agent` | `app.agent` | `agent_title_create` | `back-python/app/agent/mcp.py:191` |
| `agent_title_delete` | `agent` | `app.agent` | `agent_title_delete` | `back-python/app/agent/mcp.py:209` |
| `agent_title_list` | `agent` | `app.agent` | `agent_title_list` | `back-python/app/agent/mcp.py:185` |
| `agent_title_update` | `agent` | `app.agent` | `agent_title_update` | `back-python/app/agent/mcp.py:197` |
| `agent_update` | `agent` | `app.agent` | `agent_update` | `back-python/app/agent/mcp.py:124` |
| `team_list` | `agent` | `app.agent` | `team_list` | `back-python/app/agent/mcp.py:68` |
| `team_members` | `agent` | `app.agent` | `team_members` | `back-python/app/agent/mcp.py:86` |
| `browser_back` | `browser` | `app.browser` | `browser_back` | `back-python/app/browser/mcp.py:478` |
| `browser_click` | `browser` | `app.browser` | `browser_click` | `back-python/app/browser/mcp.py:408` |
| `browser_close` | `browser` | `app.browser` | `browser_close` | `back-python/app/browser/mcp.py:491` |
| `browser_content` | `browser` | `app.browser` | `browser_content` | `back-python/app/browser/mcp.py:328` |
| `browser_navigate` | `browser` | `app.browser` | `browser_navigate` | `back-python/app/browser/mcp.py:312` |
| `browser_open` | `browser` | `app.browser` | `browser_open` | `back-python/app/browser/mcp.py:278` |
| `browser_press` | `browser` | `app.browser` | `browser_press` | `back-python/app/browser/mcp.py:448` |
| `browser_screenshot` | `browser` | `app.browser` | `browser_screenshot` | `back-python/app/browser/mcp.py:373` |
| `browser_scroll` | `browser` | `app.browser` | `browser_scroll` | `back-python/app/browser/mcp.py:463` |
| `browser_type` | `browser` | `app.browser` | `browser_type` | `back-python/app/browser/mcp.py:423` |
| `search_web` | `browser` | `app.services` | `search_web` | `back-python/app/services/mcp.py:100` |
| `calendar_action_set` | `calendar` | `app.calendar` | `calendar_action_set` | `back-python/app/calendar/mcp.py:328` |
| `calendar_actions` | `calendar` | `app.calendar` | `calendar_actions` | `back-python/app/calendar/mcp.py:320` |
| `calendar_create_event` | `calendar` | `app.calendar` | `calendar_create_event` | `back-python/app/calendar/mcp.py:179` |
| `calendar_delete_event` | `calendar` | `app.calendar` | `calendar_delete_event` | `back-python/app/calendar/mcp.py:287` |
| `calendar_event_get` | `calendar` | `app.calendar` | `calendar_event_get` | `back-python/app/calendar/mcp.py:311` |
| `calendar_events` | `calendar` | `app.calendar` | `calendar_events` | `back-python/app/calendar/mcp.py:76` |
| `calendar_find_free_slots` | `calendar` | `app.calendar` | `calendar_find_free_slots` | `back-python/app/calendar/mcp.py:137` |
| `calendar_is_available` | `calendar` | `app.calendar` | `calendar_is_available` | `back-python/app/calendar/mcp.py:111` |
| `calendar_list` | `calendar` | `app.calendar` | `calendar_list` | `back-python/app/calendar/mcp.py:53` |
| `calendar_update_event` | `calendar` | `app.calendar` | `calendar_update_event` | `back-python/app/calendar/mcp.py:229` |
| `chat_choice_resolve` | `chat` | `app.conversation` | `chat_choice_resolve` | `back-python/app/conversation/mcp.py:1013` |
| `chat_repository_show` | `chat` | `app.conversation` | `chat_repository_show` | `back-python/app/conversation/mcp.py:130` |
| `chat_round_get` | `chat` | `app.conversation` | `chat_round_get` | `back-python/app/conversation/mcp.py:255` |
| `chat_screenshot` | `chat` | `app.chat` | `chat_screenshot` | `back-python/app/chat/mcp.py:40` |
| `voice_call_list` | `chat` | `app.voice` | `mcp_list_voice_calls` | `back-python/app/voice/mcp.py:373` |
| `voice_call_start` | `chat` | `app.voice` | `mcp_start_voice_call` | `back-python/app/voice/mcp.py:315` |
| `voice_call_stop` | `chat` | `app.voice` | `mcp_stop_voice_call` | `back-python/app/voice/mcp.py:341` |
| `voice_turn_get` | `chat` | `app.voice` | `voice_turn_get` | `back-python/app/voice/mcp.py:52` |
| `console_exec` | `console` | `app.console` | `console_exec` | `back-python/app/console/mcp.py:56` |
| `console_poll` | `console` | `app.console` | `console_poll` | `back-python/app/console/mcp.py:104` |
| `console_start` | `console` | `app.console` | `console_start` | `back-python/app/console/mcp.py:83` |
| `console_status` | `console` | `app.console` | `console_status` | `back-python/app/console/mcp.py:41` |
| `console_stop` | `console` | `app.console` | `console_stop` | `back-python/app/console/mcp.py:133` |
| `console_write` | `console` | `app.console` | `console_write` | `back-python/app/console/mcp.py:118` |
| `contact_create` | `contact` | `app.contact` | `mcp_contact_create` | `back-python/app/contact/mcp.py:68` |
| `contact_get` | `contact` | `app.contact` | `mcp_contact_get` | `back-python/app/contact/mcp.py:54` |
| `contact_list` | `contact` | `app.contact` | `mcp_contact_list` | `back-python/app/contact/mcp.py:32` |
| `contact_update` | `contact` | `app.contact` | `mcp_contact_update` | `back-python/app/contact/mcp.py:92` |
| `document_analysis_cancel` | `document` | `app.llm` | `document_analysis_cancel` | `back-python/app/llm/mcp.py:56` |
| `document_analysis_get` | `document` | `app.llm` | `document_analysis_get` | `back-python/app/llm/mcp.py:47` |
| `document_analyze` | `document` | `app.llm` | `document_analyze` | `back-python/app/llm/mcp.py:31` |
| `document_chart` | `document` | `app.document` | `document_chart` | `back-python/app/document/mcp.py:35` |
| `document_revision_compare` | `document` | `app.document` | `document_revision_compare` | `back-python/app/document/mcp.py:77` |
| `document_revision_list` | `document` | `app.document` | `document_revision_list` | `back-python/app/document/mcp.py:61` |
| `document_share` | `document` | `app.document` | `document_share` | `back-python/app/document/mcp.py:157` |
| `document_sharing` | `document` | `app.document` | `document_sharing` | `back-python/app/document/mcp.py:90` |
| `document_show` | `document` | `app.conversation` | `document_show` | `back-python/app/conversation/mcp.py:115` |
| `dataset_query` | `file_sharing` | `app.document` | `dataset_query` | `back-python/app/document/data/mcp.py:23` |
| `file_append` | `file_sharing` | `app.file_share` | `append_file` | `back-python/app/file_share/mcp.py:545` |
| `file_copy` | `file_sharing` | `app.file_share` | `copy_file` | `back-python/app/file_share/mcp.py:649` |
| `file_create` | `file_sharing` | `app.file_share` | `create_file` | `back-python/app/file_share/mcp.py:455` |
| `file_delete` | `file_sharing` | `app.file_share` | `delete_file` | `back-python/app/file_share/mcp.py:731` |
| `file_edit` | `file_sharing` | `app.file_share` | `edit_file` | `back-python/app/file_share/mcp.py:583` |
| `file_info` | `file_sharing` | `app.file_share` | `file_info` | `back-python/app/file_share/mcp.py:191` |
| `file_list` | `file_sharing` | `app.file_share` | `list_files` | `back-python/app/file_share/mcp.py:163` |
| `file_move` | `file_sharing` | `app.file_share` | `move_file` | `back-python/app/file_share/mcp.py:701` |
| `file_read` | `file_sharing` | `app.file_share` | `read_file` | `back-python/app/file_share/mcp.py:310` |
| `file_rename` | `file_sharing` | `app.file_share` | `rename_file` | `back-python/app/file_share/mcp.py:680` |
| `file_schemes` | `file_sharing` | `app.file_share` | `file_schemes` | `back-python/app/file_share/mcp.py:138` |
| `file_search` | `file_sharing` | `app.file_share` | `search_files` | `back-python/app/file_share/mcp.py:239` |
| `file_to_pdf` | `file_sharing` | `app.file_share` | `file_to_pdf` | `back-python/app/file_share/mcp.py:344` |
| `file_write` | `file_sharing` | `app.file_share` | `write_file` | `back-python/app/file_share/mcp.py:508` |
| `documentation_catalog` | `galaris` | `app.services` | `documentation_catalog` | `back-python/app/services/mcp.py:63` |
| `documentation_search` | `galaris` | `app.services` | `documentation_search` | `back-python/app/services/mcp.py:76` |
| `incident_get` | `galaris` | `app.incident` | `incident_get` | `back-python/app/incident/mcp.py:76` |
| `incidents_list` | `galaris` | `app.incident` | `incidents_list` | `back-python/app/incident/mcp.py:31` |
| `llm_call` | `galaris` | `app.llm` | `mcp_llm_call` | `back-python/app/llm/mcp.py:72` |
| `llm_calls` | `galaris` | `app.llm` | `mcp_llm_calls` | `back-python/app/llm/mcp.py:90` |
| `goal_ask_referrer` | `goal` | `app.goal` | `mcp_goal_ask_referrer` | `back-python/app/goal/mcp.py:169` |
| `goal_complete` | `goal` | `app.goal` | `mcp_goal_complete` | `back-python/app/goal/mcp.py:506` |
| `goal_create` | `goal` | `app.goal` | `mcp_goal_create` | `back-python/app/goal/mcp.py:222` |
| `goal_delete` | `goal` | `app.goal` | `mcp_goal_delete` | `back-python/app/goal/mcp.py:560` |
| `goal_pause` | `goal` | `app.goal` | `mcp_goal_pause` | `back-python/app/goal/mcp.py:458` |
| `goal_resume` | `goal` | `app.goal` | `mcp_goal_resume` | `back-python/app/goal/mcp.py:482` |
| `goal_retrospective_evidence` | `goal` | `app.goal` | `goal_retrospective_evidence` | `back-python/app/goal/mcp.py:41` |
| `goal_retrospective_learn` | `goal` | `app.goal` | `goal_retrospective_learn` | `back-python/app/goal/mcp.py:58` |
| `goal_retrospective_record` | `goal` | `app.goal` | `goal_retrospective_record` | `back-python/app/goal/mcp.py:69` |
| `goal_run_now` | `goal` | `app.goal` | `mcp_goal_run_now` | `back-python/app/goal/mcp.py:532` |
| `goal_update` | `goal` | `app.goal` | `mcp_goal_update` | `back-python/app/goal/mcp.py:379` |
| `goal_update_suivi` | `goal` | `app.goal` | `mcp_goal_update_suivi` | `back-python/app/goal/mcp.py:341` |
| `lab_campaign_get` | `lab` | `app.lab` | `lab_campaign_get` | `back-python/app/lab/mcp.py:611` |
| `lab_campaign_list` | `lab` | `app.lab` | `lab_campaign_list` | `back-python/app/lab/mcp.py:598` |
| `lab_case_create` | `lab` | `app.lab` | `lab_case_create` | `back-python/app/lab/mcp.py:290` |
| `lab_case_delete` | `lab` | `app.lab` | `lab_case_delete` | `back-python/app/lab/mcp.py:342` |
| `lab_case_duplicate` | `lab` | `app.lab` | `lab_case_duplicate` | `back-python/app/lab/mcp.py:324` |
| `lab_case_get` | `lab` | `app.lab` | `lab_case_get` | `back-python/app/lab/mcp.py:277` |
| `lab_case_import` | `lab` | `app.lab` | `lab_case_import` | `back-python/app/lab/mcp.py:408` |
| `lab_case_list` | `lab` | `app.lab` | `lab_case_list` | `back-python/app/lab/mcp.py:264` |
| `lab_case_restore_source` | `lab` | `app.lab` | `lab_case_restore_source` | `back-python/app/lab/mcp.py:361` |
| `lab_case_update` | `lab` | `app.lab` | `lab_case_update` | `back-python/app/lab/mcp.py:307` |
| `lab_content_read` | `lab` | `app.lab` | `lab_content_read` | `back-python/app/lab/mcp.py:859` |
| `lab_dataset_clone` | `lab` | `app.lab` | `lab_dataset_clone` | `back-python/app/lab/mcp.py:229` |
| `lab_dataset_create` | `lab` | `app.lab` | `lab_dataset_create` | `back-python/app/lab/mcp.py:196` |
| `lab_dataset_delete` | `lab` | `app.lab` | `lab_dataset_delete` | `back-python/app/lab/mcp.py:247` |
| `lab_dataset_generate` | `lab` | `app.lab` | `lab_dataset_generate` | `back-python/app/lab/mcp.py:644` |
| `lab_dataset_get` | `lab` | `app.lab` | `lab_dataset_get` | `back-python/app/lab/mcp.py:181` |
| `lab_dataset_list` | `lab` | `app.lab` | `lab_dataset_list` | `back-python/app/lab/mcp.py:168` |
| `lab_dataset_update` | `lab` | `app.lab` | `lab_dataset_update` | `back-python/app/lab/mcp.py:212` |
| `lab_expected_generate` | `lab` | `app.lab` | `lab_expected_generate` | `back-python/app/lab/mcp.py:662` |
| `lab_get` | `lab` | `app.lab` | `lab_get` | `back-python/app/lab/mcp.py:105` |
| `lab_input_preview` | `lab` | `app.lab` | `lab_input_preview` | `back-python/app/lab/mcp.py:382` |
| `lab_list` | `lab` | `app.lab` | `lab_list` | `back-python/app/lab/mcp.py:88` |
| `lab_models` | `lab` | `app.lab` | `lab_models` | `back-python/app/lab/mcp.py:123` |
| `lab_operation_cancel` | `lab` | `app.lab` | `lab_operation_cancel` | `back-python/app/lab/mcp.py:741` |
| `lab_operation_get` | `lab` | `app.lab` | `lab_operation_get` | `back-python/app/lab/mcp.py:728` |
| `lab_process_campaign_cancel` | `lab` | `app.lab` | `lab_process_campaign_cancel` | `back-python/app/lab/mcp.py:76` |
| `lab_process_campaign_get` | `lab` | `app.lab` | `lab_process_campaign_get` | `back-python/app/lab/mcp.py:68` |
| `lab_process_campaign_start` | `lab` | `app.lab` | `lab_process_campaign_start` | `back-python/app/lab/mcp.py:53` |
| `lab_process_dataset_create` | `lab` | `app.lab` | `lab_process_dataset_create` | `back-python/app/lab/mcp.py:36` |
| `lab_process_dataset_generate` | `lab` | `app.lab` | `lab_process_dataset_generate` | `back-python/app/lab/mcp.py:43` |
| `lab_prompt_defaults` | `lab` | `app.lab` | `lab_prompt_defaults` | `back-python/app/lab/mcp.py:148` |
| `lab_review_get` | `lab` | `app.lab` | `lab_review_get` | `back-python/app/lab/mcp.py:830` |
| `lab_review_list` | `lab` | `app.lab` | `lab_review_list` | `back-python/app/lab/mcp.py:817` |
| `lab_review_submit` | `lab` | `app.lab` | `lab_review_submit` | `back-python/app/lab/mcp.py:843` |
| `lab_run_analyze` | `lab` | `app.lab` | `lab_run_analyze` | `back-python/app/lab/mcp.py:686` |
| `lab_run_cancel` | `lab` | `app.lab` | `lab_run_cancel` | `back-python/app/lab/mcp.py:530` |
| `lab_run_compare` | `lab` | `app.lab` | `lab_run_compare` | `back-python/app/lab/mcp.py:624` |
| `lab_run_delete` | `lab` | `app.lab` | `lab_run_delete` | `back-python/app/lab/mcp.py:577` |
| `lab_run_get` | `lab` | `app.lab` | `lab_run_get` | `back-python/app/lab/mcp.py:504` |
| `lab_run_list` | `lab` | `app.lab` | `lab_run_list` | `back-python/app/lab/mcp.py:491` |
| `lab_run_rejudge` | `lab` | `app.lab` | `lab_run_rejudge` | `back-python/app/lab/mcp.py:558` |
| `lab_run_results` | `lab` | `app.lab` | `lab_run_results` | `back-python/app/lab/mcp.py:517` |
| `lab_run_resume` | `lab` | `app.lab` | `lab_run_resume` | `back-python/app/lab/mcp.py:543` |
| `lab_run_start` | `lab` | `app.lab` | `lab_run_start` | `back-python/app/lab/mcp.py:475` |
| `lab_source_list` | `lab` | `app.lab` | `lab_source_list` | `back-python/app/lab/mcp.py:395` |
| `lab_topic_agent_list` | `lab` | `app.lab` | `lab_topic_agent_list` | `back-python/app/lab/mcp.py:425` |
| `lab_topic_messages_import` | `lab` | `app.lab` | `lab_topic_messages_import` | `back-python/app/lab/mcp.py:462` |
| `lab_topic_messages_preview` | `lab` | `app.lab` | `lab_topic_messages_preview` | `back-python/app/lab/mcp.py:449` |
| `lab_topic_person_list` | `lab` | `app.lab` | `lab_topic_person_list` | `back-python/app/lab/mcp.py:436` |
| `lab_work_add` | `lab` | `app.lab` | `lab_work_add` | `back-python/app/lab/mcp.py:778` |
| `lab_work_analyze` | `lab` | `app.lab` | `lab_work_analyze` | `back-python/app/lab/mcp.py:709` |
| `lab_work_candidates` | `lab` | `app.lab` | `lab_work_candidates` | `back-python/app/lab/mcp.py:752` |
| `lab_work_diagnoses` | `lab` | `app.lab` | `lab_work_diagnoses` | `back-python/app/lab/mcp.py:804` |
| `lab_work_list` | `lab` | `app.lab` | `lab_work_list` | `back-python/app/lab/mcp.py:765` |
| `lab_work_remove` | `lab` | `app.lab` | `lab_work_remove` | `back-python/app/lab/mcp.py:790` |
| `mail_connection_status` | `mail` | `bridge.mail` | `mail_connection_status` | `back-python/bridge/mail/mcp.py:45` |
| `mail_forward` | `mail` | `bridge.mail` | `mail_forward` | `back-python/bridge/mail/mcp.py:221` |
| `mail_get` | `mail` | `bridge.mail` | `mail_get` | `back-python/bridge/mail/mcp.py:121` |
| `mail_list_mailboxes` | `mail` | `bridge.mail` | `mail_list_mailboxes` | `back-python/bridge/mail/mcp.py:56` |
| `mail_move` | `mail` | `bridge.mail` | `mail_move` | `back-python/bridge/mail/mcp.py:290` |
| `mail_process` | `mail` | `bridge.mail` | `mail_process` | `back-python/bridge/mail/mcp.py:34` |
| `mail_reply` | `mail` | `bridge.mail` | `mail_reply` | `back-python/bridge/mail/mcp.py:186` |
| `mail_search` | `mail` | `bridge.mail` | `mail_search` | `back-python/bridge/mail/mcp.py:70` |
| `mail_send` | `mail` | `bridge.mail` | `mail_send` | `back-python/bridge/mail/mcp.py:147` |
| `mail_set_flags` | `mail` | `bridge.mail` | `mail_set_flags` | `back-python/bridge/mail/mcp.py:266` |
| `mail_trash` | `mail` | `bridge.mail` | `mail_trash` | `back-python/bridge/mail/mcp.py:299` |
| `memory_forget` | `memory` | `app.memory` | `memory_forget` | `back-python/app/memory/mcp.py:330` |
| `memory_remember` | `memory` | `app.memory` | `memory_remember` | `back-python/app/memory/mcp.py:213` |
| `memory_summarize` | `memory` | `app.memory` | `memory_summarize` | `back-python/app/memory/mcp.py:353` |
| `memory_upcoming` | `memory` | `app.memory` | `memory_upcoming` | `back-python/app/memory/mcp.py:307` |
| `messenger_list_rooms` | `messenger` | `app.messenger` | `mcp_list_rooms` | `back-python/app/messenger/mcp.py:784` |
| `messenger_room_history` | `messenger` | `app.messenger` | `mcp_room_history` | `back-python/app/messenger/mcp.py:822` |
| `messenger_room_send_file` | `messenger` | `app.messenger` | `mcp_room_send_file` | `back-python/app/messenger/mcp.py:1045` |
| `messenger_room_send_message` | `messenger` | `app.messenger` | `mcp_room_send_message` | `back-python/app/messenger/mcp.py:335` |
| `messenger_search_users` | `messenger` | `app.messenger` | `mcp_search_users` | `back-python/app/messenger/mcp.py:897` |
| `messenger_send_audio_message` | `messenger` | `app.messenger` | `mcp_send_audio_message` | `back-python/app/messenger/mcp.py:671` |
| `messenger_send_file_to_user` | `messenger` | `app.messenger` | `mcp_send_file_to_user` | `back-python/app/messenger/mcp.py:989` |
| `messenger_send_message_to_user` | `messenger` | `app.messenger` | `mcp_send_message_to_user` | `back-python/app/messenger/mcp.py:391` |
| `audio_listen` | `multimedia` | `app.multimedia` | `audio_listen` | `back-python/app/multimedia/mcp.py:14` |
| `audio_transcribe` | `multimedia` | `app.audio` | `transcribe_audio_file` | `back-python/app/audio/mcp.py:344` |
| `image_from_pdf` | `multimedia` | `app.image` | `image_from_pdf` | `back-python/app/image/mcp.py:140` |
| `image_generate` | `multimedia` | `app.image` | `generate_image` | `back-python/app/image/mcp.py:194` |
| `image_read` | `multimedia` | `app.image` | `describe_image` | `back-python/app/image/mcp.py:278` |
| `multimedia_get_run` | `multimedia` | `app.multimedia` | `multimedia_get_run` | `back-python/app/multimedia/mcp.py:67` |
| `music_generate` | `multimedia` | `app.multimedia` | `music_generate` | `back-python/app/multimedia/mcp.py:43` |
| `sound_generate` | `multimedia` | `app.multimedia` | `sound_generate` | `back-python/app/multimedia/mcp.py:36` |
| `video_generate` | `multimedia` | `app.multimedia` | `video_generate` | `back-python/app/multimedia/mcp.py:52` |
| `video_read` | `multimedia` | `app.multimedia` | `video_read` | `back-python/app/multimedia/mcp.py:19` |
| `process_activity_complete` | `process` | `app.process` | `process_activity_complete` | `back-python/app/process/mcp.py:93` |
| `process_activity_question` | `process` | `app.process` | `process_activity_question` | `back-python/app/process/mcp.py:108` |
| `process_admin_analyze_run` | `process` | `app.process` | `process_admin_analyze_run` | `back-python/app/process/mcp.py:630` |
| `process_admin_cancel_run` | `process` | `app.process` | `process_admin_cancel_run` | `back-python/app/process/mcp.py:602` |
| `process_admin_create` | `process` | `app.process` | `process_admin_create` | `back-python/app/process/mcp.py:389` |
| `process_admin_delete` | `process` | `app.process` | `process_admin_delete` | `back-python/app/process/mcp.py:472` |
| `process_admin_delete_run` | `process` | `app.process` | `process_admin_delete_run` | `back-python/app/process/mcp.py:644` |
| `process_admin_engines` | `process` | `app.process` | `process_admin_engines` | `back-python/app/process/mcp.py:303` |
| `process_admin_get` | `process` | `app.process` | `process_admin_get` | `back-python/app/process/mcp.py:369` |
| `process_admin_get_run` | `process` | `app.process` | `process_admin_get_run` | `back-python/app/process/mcp.py:568` |
| `process_admin_list` | `process` | `app.process` | `process_admin_list` | `back-python/app/process/mcp.py:338` |
| `process_admin_list_runs` | `process` | `app.process` | `process_admin_list_runs` | `back-python/app/process/mcp.py:537` |
| `process_admin_refresh_run` | `process` | `app.process` | `process_admin_refresh_run` | `back-python/app/process/mcp.py:588` |
| `process_admin_retry_run` | `process` | `app.process` | `process_admin_retry_run` | `back-python/app/process/mcp.py:616` |
| `process_admin_start` | `process` | `app.process` | `process_admin_start` | `back-python/app/process/mcp.py:494` |
| `process_admin_sync` | `process` | `app.process` | `process_admin_sync` | `back-python/app/process/mcp.py:321` |
| `process_admin_update` | `process` | `app.process` | `process_admin_update` | `back-python/app/process/mcp.py:420` |
| `process_analyze_run` | `process` | `app.process` | `process_analyze_run` | `back-python/app/process/mcp.py:285` |
| `process_archive` | `process` | `app.process` | `process_archive` | `back-python/app/process/mcp.py:158` |
| `process_create` | `process` | `app.process` | `process_create` | `back-python/app/process/mcp.py:116` |
| `process_history` | `process` | `app.process` | `process_history` | `back-python/app/process/mcp.py:144` |
| `process_pending` | `process` | `app.conversation` | `process_pending` | `back-python/app/conversation/mcp.py:1072` |
| `process_prepare` | `process` | `app.conversation` | `process_prepare` | `back-python/app/conversation/mcp.py:1164` |
| `process_respond` | `process` | `app.conversation` | `process_respond` | `back-python/app/conversation/mcp.py:1063` |
| `process_restore` | `process` | `app.process` | `process_restore` | `back-python/app/process/mcp.py:152` |
| `process_run_cancel` | `process` | `app.process` | `process_run_cancel` | `back-python/app/process/mcp.py:202` |
| `process_run_children` | `process` | `app.process` | `process_run_children` | `back-python/app/process/mcp.py:173` |
| `process_run_control` | `process` | `app.process` | `process_run_control` | `back-python/app/process/mcp.py:193` |
| `process_run_metrics` | `process` | `app.process` | `process_run_metrics` | `back-python/app/process/mcp.py:187` |
| `process_run_occurrence` | `process` | `app.process` | `process_run_occurrence` | `back-python/app/process/mcp.py:181` |
| `process_run_retry` | `process` | `app.process` | `process_run_retry` | `back-python/app/process/mcp.py:219` |
| `process_run_signal` | `process` | `app.process` | `process_run_signal` | `back-python/app/process/mcp.py:210` |
| `process_share` | `process` | `app.process` | `process_share` | `back-python/app/process/mcp.py:164` |
| `process_start` | `process` | `app.process` | `process_start` | `back-python/app/process/mcp.py:243` |
| `process_start_conversation` | `process` | `app.conversation` | `process_start_conversation` | `back-python/app/conversation/mcp.py:1197` |
| `process_update` | `process` | `app.process` | `process_update` | `back-python/app/process/mcp.py:125` |
| `process_validate` | `process` | `app.process` | `process_validate` | `back-python/app/process/mcp.py:135` |
| `project_archive` | `project` | `app.project` | `project_archive` | `back-python/app/project/mcp.py:426` |
| `project_attach` | `project` | `app.project` | `project_attach` | `back-python/app/project/mcp.py:373` |
| `project_catalog` | `project` | `app.project` | `project_catalog` | `back-python/app/project/mcp.py:142` |
| `project_comment` | `project` | `app.project` | `project_comment` | `back-python/app/project/mcp.py:346` |
| `project_configure` | `project` | `app.project` | `project_configure` | `back-python/app/project/mcp.py:504` |
| `project_create` | `project` | `app.project` | `project_create` | `back-python/app/project/mcp.py:173` |
| `project_edit` | `project` | `app.project` | `project_edit` | `back-python/app/project/mcp.py:214` |
| `project_get` | `project` | `app.project` | `project_get` | `back-python/app/project/mcp.py:126` |
| `project_link` | `project` | `app.project` | `project_link` | `back-python/app/project/mcp.py:451` |
| `project_list` | `project` | `app.project` | `project_list` | `back-python/app/project/mcp.py:78` |
| `project_move` | `project` | `app.project` | `project_move` | `back-python/app/project/mcp.py:265` |
| `project_preview` | `project` | `app.project` | `project_preview` | `back-python/app/project/mcp.py:157` |
| `project_share` | `project` | `app.project` | `project_share` | `back-python/app/project/mcp.py:317` |
| `project_time` | `project` | `app.project` | `project_time` | `back-python/app/project/mcp.py:398` |
| `project_transfer` | `project` | `app.project` | `project_transfer` | `back-python/app/project/mcp.py:291` |
| `project_transition` | `project` | `app.project` | `project_transition` | `back-python/app/project/mcp.py:239` |
| `project_unlink` | `project` | `app.project` | `project_unlink` | `back-python/app/project/mcp.py:478` |
| `rest_request` | `rest` | `app.services` | `rest_request` | `back-python/app/services/mcp.py:43` |
| `service_catalog_refresh` | `service` | `app.services` | `service_catalog_refresh` | `back-python/app/services/mcp.py:421` |
| `service_connection_create` | `service` | `app.connection` | `service_connection_create` | `back-python/app/connection/mcp.py:20` |
| `service_connection_delete` | `service` | `app.connection` | `service_connection_delete` | `back-python/app/connection/mcp.py:30` |
| `service_connection_function_list` | `service` | `app.connection` | `service_connection_function_list` | `back-python/app/connection/mcp.py:50` |
| `service_connection_function_set` | `service` | `app.connection` | `service_connection_function_set` | `back-python/app/connection/mcp.py:55` |
| `service_connection_get` | `service` | `app.connection` | `service_connection_get` | `back-python/app/connection/mcp.py:15` |
| `service_connection_list` | `service` | `app.connection` | `service_connection_list` | `back-python/app/connection/mcp.py:10` |
| `service_connection_param_delete` | `service` | `app.connection` | `service_connection_param_delete` | `back-python/app/connection/mcp.py:40` |
| `service_connection_params_set` | `service` | `app.connection` | `service_connection_params_set` | `back-python/app/connection/mcp.py:35` |
| `service_connection_test` | `service` | `app.connection` | `service_connection_test` | `back-python/app/connection/mcp.py:45` |
| `service_connection_update` | `service` | `app.connection` | `service_connection_update` | `back-python/app/connection/mcp.py:25` |
| `service_create` | `service` | `app.services` | `service_create` | `back-python/app/services/mcp.py:367` |
| `service_delete` | `service` | `app.services` | `service_delete` | `back-python/app/services/mcp.py:385` |
| `service_function_get` | `service` | `app.services` | `service_function_get` | `back-python/app/services/mcp.py:409` |
| `service_function_list` | `service` | `app.services` | `service_function_list` | `back-python/app/services/mcp.py:403` |
| `service_function_set` | `service` | `app.services` | `service_function_set` | `back-python/app/services/mcp.py:415` |
| `service_get` | `service` | `app.services` | `service_get` | `back-python/app/services/mcp.py:361` |
| `service_global_params_set` | `service` | `app.services` | `service_global_params_set` | `back-python/app/services/mcp.py:391` |
| `service_impact` | `service` | `app.services` | `service_impact` | `back-python/app/services/mcp.py:379` |
| `service_list` | `service` | `app.services` | `service_list` | `back-python/app/services/mcp.py:355` |
| `service_mcp_test` | `service` | `app.services` | `service_mcp_test` | `back-python/app/services/mcp.py:397` |
| `service_update` | `service` | `app.services` | `service_update` | `back-python/app/services/mcp.py:373` |
| `services_list` | `service` | `app.services` | `list_mcp_tools` | `back-python/app/services/mcp.py:117` |
| `skill_delete` | `skills` | `app.skill` | `mcp_skill_delete` | `back-python/app/skill/mcp.py:64` |
| `skill_read` | `skills` | `app.skill` | `mcp_skill_read` | `back-python/app/skill/mcp.py:31` |
| `skill_release_ownership` | `skills` | `app.skill` | `mcp_skill_release_ownership` | `back-python/app/skill/mcp.py:90` |
| `skill_set_authorization` | `skills` | `app.skill` | `mcp_skill_set_authorization` | `back-python/app/skill/mcp.py:72` |
| `skill_set_category_authorization` | `skills` | `app.skill` | `mcp_skill_set_category_authorization` | `back-python/app/skill/mcp.py:81` |
| `skill_set_enabled` | `skills` | `app.skill` | `mcp_skill_set_enabled` | `back-python/app/skill/mcp.py:56` |
| `skill_update` | `skills` | `app.skill` | `mcp_skill_update` | `back-python/app/skill/mcp.py:48` |
| `skills_list` | `skills` | `app.skill` | `mcp_skills_list` | `back-python/app/skill/mcp.py:14` |
| `work_cancel` | `work` | `app.conversation` | `work_cancel` | `back-python/app/conversation/mcp.py:1147` |
| `work_get` | `work` | `app.conversation` | `work_get` | `back-python/app/conversation/mcp.py:991` |
| `work_list` | `work` | `app.conversation` | `work_list` | `back-python/app/conversation/mcp.py:946` |
| `work_pause` | `work` | `app.conversation` | `work_pause` | `back-python/app/conversation/mcp.py:1101` |
| `work_resume` | `work` | `app.conversation` | `work_resume` | `back-python/app/conversation/mcp.py:1120` |
| `work_run` | `work` | `app.conversation` | `work_run` | `back-python/app/conversation/mcp.py:626` |
| `work_update` | `work` | `app.work` | `mcp_work_update` | `back-python/app/work/mcp.py:114` |

## Privilèges déclarés

| Constante | Module | Libellé | Source |
|---|---|---|---|
| `AGENT_ACCESS` | `app.agent` | privilege.AGENT_ACCESS | `back-python/app/agent/privileges.py:5` |
| `AGENT_API_ACCESS` | `app.agent` | privilege.AGENT_API_ACCESS | `back-python/app/agent/privileges.py:7` |
| `AGENT_EDIT` | `app.agent` | privilege.AGENT_EDIT | `back-python/app/agent/privileges.py:6` |
| `AGENT_MANAGE_ALL` | `app.agent` | privilege.AGENT_MANAGE_ALL | `back-python/app/agent/privileges.py:8` |
| `JANUS_CONFIG_ACCESS` | `app.agent` | privilege.JANUS_CONFIG_ACCESS | `back-python/app/agent/privileges.py:10` |
| `JANUS_CONFIG_EDIT` | `app.agent` | privilege.JANUS_CONFIG_EDIT | `back-python/app/agent/privileges.py:12` |
| `AUDIO_CONFIG_ACCESS` | `app.audio` | privilege.AUDIO_CONFIG_ACCESS | `back-python/app/audio/privileges.py:2` |
| `AUDIO_CONFIG_EDIT` | `app.audio` | privilege.AUDIO_CONFIG_EDIT | `back-python/app/audio/privileges.py:4` |
| `BROWSER_CONFIG_ACCESS` | `app.browser` | privilege.BROWSER_CONFIG_ACCESS | `back-python/app/browser/privileges.py:2` |
| `BROWSER_CONFIG_EDIT` | `app.browser` | privilege.BROWSER_CONFIG_EDIT | `back-python/app/browser/privileges.py:4` |
| `CALENDAR_ACCESS` | `app.calendar` | privilege.CALENDAR_ACCESS | `back-python/app/calendar/privileges.py:2` |
| `CALENDAR_EDIT` | `app.calendar` | privilege.CALENDAR_EDIT | `back-python/app/calendar/privileges.py:4` |
| `CHAT_ACCESS` | `app.chat` | privilege.CHAT_ACCESS | `back-python/app/chat/privileges.py:3` |
| `CHAT_CALL` | `app.chat` | privilege.CHAT_CALL | `back-python/app/chat/privileges.py:6` |
| `CHAT_IMPERSONATE` | `app.chat` | privilege.CHAT_IMPERSONATE | `back-python/app/chat/privileges.py:7` |
| `CHAT_MANAGE` | `app.chat` | privilege.CHAT_MANAGE | `back-python/app/chat/privileges.py:5` |
| `CHAT_SEND` | `app.chat` | privilege.CHAT_SEND | `back-python/app/chat/privileges.py:4` |
| `CODE_ACCESS` | `app.code` | privilege.CODE_ACCESS | `back-python/app/code/privileges.py:1` |
| `CONNECTION_ACCESS` | `app.connection` | privilege.CONNECTION_ACCESS | `back-python/app/connection/privileges.py:5` |
| `CONNECTION_EDIT` | `app.connection` | privilege.CONNECTION_EDIT | `back-python/app/connection/privileges.py:6` |
| `CONSOLE_ACCESS` | `app.console` | privilege.CONSOLE_ACCESS | `back-python/app/console/privileges.py:3` |
| `CONSOLE_ADMIN` | `app.console` | privilege.CONSOLE_ADMIN | `back-python/app/console/privileges.py:4` |
| `CONTACT_ACCESS` | `app.contact` | privilege.CONTACT_ACCESS | `back-python/app/contact/privileges.py:1` |
| `CONTACT_EDIT` | `app.contact` | privilege.CONTACT_EDIT | `back-python/app/contact/privileges.py:2` |
| `CONVERSATION_ACCESS` | `app.conversation` | privilege.CONVERSATION_ACCESS | `back-python/app/conversation/privileges.py:1` |
| `CONVERSATION_CONTROL` | `app.conversation` | privilege.CONVERSATION_CONTROL | `back-python/app/conversation/privileges.py:2` |
| `DASHBOARD_ACCESS` | `app.dashboard` | privilege.DASHBOARD_ACCESS | `back-python/app/dashboard/privileges.py:1` |
| `DATASET_ADMIN` | `app.document` | privilege.DATASET_ADMIN | `back-python/app/document/data/privileges.py:3` |
| `DATASET_EDIT` | `app.document` | privilege.DATASET_EDIT | `back-python/app/document/data/privileges.py:2` |
| `DATASET_READ` | `app.document` | privilege.DATASET_READ | `back-python/app/document/data/privileges.py:1` |
| `DOCUMENT_ACCESS` | `app.document` | privilege.DOCUMENT_ACCESS | `back-python/app/document/privileges.py:3` |
| `DOCUMENT_ADMIN` | `app.document` | privilege.DOCUMENT_ADMIN | `back-python/app/document/privileges.py:5` |
| `DOCUMENT_ASSIGN_ALL_USERS` | `app.document` | privilege.DOCUMENT_ASSIGN_ALL_USERS | `back-python/app/document/privileges.py:6` |
| `DOCUMENT_EDIT` | `app.document` | privilege.DOCUMENT_EDIT | `back-python/app/document/privileges.py:4` |
| `DREAM_ACCESS` | `app.dream` | privilege.DREAM_ACCESS | `back-python/app/dream/privileges.py:1` |
| `DREAM_CONFIG_ACCESS` | `app.dream` | privilege.DREAM_CONFIG_ACCESS | `back-python/app/dream/privileges.py:4` |
| `DREAM_EDIT` | `app.dream` | privilege.DREAM_EDIT | `back-python/app/dream/privileges.py:2` |
| `FILE_ACCESS` | `app.file_share` | privilege.FILE_ACCESS | `back-python/app/file_share/privileges.py:1` |
| `FILE_EDIT` | `app.file_share` | privilege.FILE_EDIT | `back-python/app/file_share/privileges.py:2` |
| `FILE_INDEX_ACCESS` | `app.file_share` | privilege.FILE_INDEX_ACCESS | `back-python/app/file_share/privileges.py:3` |
| `FILE_INDEX_RUN` | `app.file_share` | privilege.FILE_INDEX_RUN | `back-python/app/file_share/privileges.py:4` |
| `GOAL_ACCESS` | `app.goal` | privilege.GOAL_ACCESS | `back-python/app/goal/privileges.py:3` |
| `GOAL_CONFIG_ACCESS` | `app.goal` | privilege.GOAL_CONFIG_ACCESS | `back-python/app/goal/privileges.py:6` |
| `GOAL_CONFIG_EDIT` | `app.goal` | privilege.GOAL_CONFIG_EDIT | `back-python/app/goal/privileges.py:8` |
| `GOAL_EDIT` | `app.goal` | privilege.GOAL_EDIT | `back-python/app/goal/privileges.py:4` |
| `HARNESS_CONFIG_ACCESS` | `app.harnesses` | privilege.HARNESS_CONFIG_ACCESS | `back-python/app/harnesses/privileges.py:1` |
| `HARNESS_CONFIG_EDIT` | `app.harnesses` | privilege.HARNESS_CONFIG_EDIT | `back-python/app/harnesses/privileges.py:2` |
| `INCIDENT_ACCESS` | `app.incident` | privilege.INCIDENT_ACCESS | `back-python/app/incident/privileges.py:3` |
| `INCIDENT_EDIT` | `app.incident` | privilege.INCIDENT_EDIT | `back-python/app/incident/privileges.py:4` |
| `INCIDENT_PURGE` | `app.incident` | privilege.INCIDENT_PURGE | `back-python/app/incident/privileges.py:5` |
| `CONVERSATION_EXECUTOR_EVALUATION_ACCESS` | `app.lab` | privilege.CONVERSATION_EXECUTOR_EVALUATION_ACCESS | `back-python/app/lab/privileges.py:30` |
| `CONVERSATION_EXECUTOR_EVALUATION_EDIT` | `app.lab` | privilege.CONVERSATION_EXECUTOR_EVALUATION_EDIT | `back-python/app/lab/privileges.py:31` |
| `DISPATCHER_EVALUATION_ACCESS` | `app.lab` | privilege.DISPATCHER_EVALUATION_ACCESS | `back-python/app/lab/privileges.py:8` |
| `DISPATCHER_EVALUATION_EDIT` | `app.lab` | privilege.DISPATCHER_EVALUATION_EDIT | `back-python/app/lab/privileges.py:9` |
| `EVALUATION_ACCESS` | `app.lab` | privilege.EVALUATION_ACCESS | `back-python/app/lab/privileges.py:3` |
| `EVALUATION_EDIT` | `app.lab` | privilege.EVALUATION_EDIT | `back-python/app/lab/privileges.py:4` |
| `GOAL_TRACKING_EVALUATION_ACCESS` | `app.lab` | privilege.GOAL_TRACKING_EVALUATION_ACCESS | `back-python/app/lab/privileges.py:24` |
| `GOAL_TRACKING_EVALUATION_EDIT` | `app.lab` | privilege.GOAL_TRACKING_EVALUATION_EDIT | `back-python/app/lab/privileges.py:25` |
| `MEMORY_EXTRACTION_EVALUATION_ACCESS` | `app.lab` | privilege.MEMORY_EXTRACTION_EVALUATION_ACCESS | `back-python/app/lab/privileges.py:18` |
| `MEMORY_EXTRACTION_EVALUATION_EDIT` | `app.lab` | privilege.MEMORY_EXTRACTION_EVALUATION_EDIT | `back-python/app/lab/privileges.py:19` |
| `OUTCOME_REFLECTION_EVALUATION_ACCESS` | `app.lab` | privilege.OUTCOME_REFLECTION_EVALUATION_ACCESS | `back-python/app/lab/privileges.py:21` |
| `OUTCOME_REFLECTION_EVALUATION_EDIT` | `app.lab` | privilege.OUTCOME_REFLECTION_EVALUATION_EDIT | `back-python/app/lab/privileges.py:22` |
| `PLANNER_EVALUATION_ACCESS` | `app.lab` | privilege.PLANNER_EVALUATION_ACCESS | `back-python/app/lab/privileges.py:12` |
| `PLANNER_EVALUATION_EDIT` | `app.lab` | privilege.PLANNER_EVALUATION_EDIT | `back-python/app/lab/privileges.py:13` |
| `PROCESS_EVALUATION_ACCESS` | `app.lab` | privilege.PROCESS_EVALUATION_ACCESS | `back-python/app/lab/privileges.py:5` |
| `PROCESS_EVALUATION_EDIT` | `app.lab` | privilege.PROCESS_EVALUATION_EDIT | `back-python/app/lab/privileges.py:6` |
| `TOPIC_CLASSIFICATION_EVALUATION_ACCESS` | `app.lab` | privilege.TOPIC_CLASSIFICATION_EVALUATION_ACCESS | `back-python/app/lab/privileges.py:15` |
| `TOPIC_CLASSIFICATION_EVALUATION_EDIT` | `app.lab` | privilege.TOPIC_CLASSIFICATION_EVALUATION_EDIT | `back-python/app/lab/privileges.py:16` |
| `VOICE_EXECUTOR_EVALUATION_ACCESS` | `app.lab` | privilege.VOICE_EXECUTOR_EVALUATION_ACCESS | `back-python/app/lab/privileges.py:33` |
| `VOICE_EXECUTOR_EVALUATION_EDIT` | `app.lab` | privilege.VOICE_EXECUTOR_EVALUATION_EDIT | `back-python/app/lab/privileges.py:34` |
| `WORK_EXECUTOR_EVALUATION_ACCESS` | `app.lab` | privilege.WORK_EXECUTOR_EVALUATION_ACCESS | `back-python/app/lab/privileges.py:27` |
| `WORK_EXECUTOR_EVALUATION_EDIT` | `app.lab` | privilege.WORK_EXECUTOR_EVALUATION_EDIT | `back-python/app/lab/privileges.py:28` |
| `LLM_API_ACCESS` | `app.llm` | privilege.LLM_API_ACCESS | `back-python/app/llm/privileges.py:5` |
| `LLM_BUDGET_ADMIN` | `app.llm` | privilege.LLM_BUDGET_ADMIN | `back-python/app/llm/privileges.py:13` |
| `LLM_BUDGET_EDIT_OWN` | `app.llm` | privilege.LLM_BUDGET_EDIT_OWN | `back-python/app/llm/privileges.py:14` |
| `LLM_CALL_ACCESS` | `app.llm` | privilege.LLM_CALL_ACCESS | `back-python/app/llm/privileges.py:11` |
| `LLM_CALL_CONTROL` | `app.llm` | privilege.LLM_CALL_CONTROL | `back-python/app/llm/privileges.py:12` |
| `LLM_CALL_PURGE` | `app.llm` | privilege.LLM_CALL_PURGE | `back-python/app/llm/privileges.py:6` |
| `LLM_MODEL_ACCESS` | `app.llm` | privilege.LLM_MODEL_ACCESS | `back-python/app/llm/privileges.py:7` |
| `LLM_MODEL_EDIT` | `app.llm` | privilege.LLM_MODEL_EDIT | `back-python/app/llm/privileges.py:8` |
| `LLM_PROFILE_ACCESS` | `app.llm` | privilege.LLM_PROFILE_ACCESS | `back-python/app/llm/privileges.py:9` |
| `LLM_PROFILE_EDIT` | `app.llm` | privilege.LLM_PROFILE_EDIT | `back-python/app/llm/privileges.py:10` |
| `LLM_PROVIDER_ACCESS` | `app.llm` | privilege.LLM_PROVIDER_ACCESS | `back-python/app/llm/privileges.py:3` |
| `LLM_PROVIDER_EDIT` | `app.llm` | privilege.LLM_PROVIDER_EDIT | `back-python/app/llm/privileges.py:4` |
| `MCP_API_ACCESS` | `app.mcp` | privilege.MCP_API_ACCESS | `back-python/app/mcp/privileges.py:3` |
| `MEMORY_ACCESS` | `app.memory` | privilege.MEMORY_ACCESS | `back-python/app/memory/privileges.py:3` |
| `MEMORY_ADMIN` | `app.memory` | privilege.MEMORY_ADMIN | `back-python/app/memory/privileges.py:5` |
| `MEMORY_CONFIG_ACCESS` | `app.memory` | privilege.MEMORY_CONFIG_ACCESS | `back-python/app/memory/privileges.py:7` |
| `MEMORY_CONFIG_EDIT` | `app.memory` | privilege.MEMORY_CONFIG_EDIT | `back-python/app/memory/privileges.py:9` |
| `MEMORY_EDIT` | `app.memory` | privilege.MEMORY_EDIT | `back-python/app/memory/privileges.py:4` |
| `MESSAGING_CONFIG_ACCESS` | `app.messenger` | privilege.MESSAGING_CONFIG_ACCESS | `back-python/app/messenger/privileges.py:2` |
| `MESSAGING_CONFIG_EDIT` | `app.messenger` | privilege.MESSAGING_CONFIG_EDIT | `back-python/app/messenger/privileges.py:4` |
| `PLUGIN_ACCESS` | `app.plugin` | privilege.PLUGIN_ACCESS | `back-python/app/plugin/privileges.py:3` |
| `PLUGIN_EDIT` | `app.plugin` | privilege.PLUGIN_EDIT | `back-python/app/plugin/privileges.py:4` |
| `PROCESS_ADMIN` | `app.process` | privilege.PROCESS_ADMIN | `back-python/app/process/privileges.py:6` |
| `PROCESS_CONFIG_ACCESS` | `app.process` | privilege.PROCESS_CONFIG_ACCESS | `back-python/app/process/privileges.py:8` |
| `PROCESS_CONFIG_EDIT` | `app.process` | privilege.PROCESS_CONFIG_EDIT | `back-python/app/process/privileges.py:10` |
| `PROCESS_EDIT` | `app.process` | privilege.PROCESS_EDIT | `back-python/app/process/privileges.py:4` |
| `PROCESS_LAUNCH` | `app.process` | privilege.PROCESS_LAUNCH | `back-python/app/process/privileges.py:5` |
| `PROCESS_READ` | `app.process` | privilege.PROCESS_READ | `back-python/app/process/privileges.py:3` |
| `PROJECT_ACCESS` | `app.project` | privilege.PROJECT_ACCESS | `back-python/app/project/privileges.py:3` |
| `PROJECT_ADMIN` | `app.project` | privilege.PROJECT_ADMIN | `back-python/app/project/privileges.py:7` |
| `PROJECT_COMMENT` | `app.project` | privilege.PROJECT_COMMENT | `back-python/app/project/privileges.py:5` |
| `PROJECT_CONFIG_EDIT` | `app.project` | privilege.PROJECT_CONFIG_EDIT | `back-python/app/project/privileges.py:6` |
| `PROJECT_EDIT` | `app.project` | privilege.PROJECT_EDIT | `back-python/app/project/privileges.py:4` |
| `PERMISSION_ACCESS` | `app.services` | privilege.PERMISSION_ACCESS | `back-python/app/services/privileges.py:7` |
| `PERMISSION_DECIDE` | `app.services` | privilege.PERMISSION_DECIDE | `back-python/app/services/privileges.py:8` |
| `PERMISSION_REVOKE` | `app.services` | privilege.PERMISSION_REVOKE | `back-python/app/services/privileges.py:9` |
| `SERVICE_ACCESS` | `app.services` | privilege.SERVICE_ACCESS | `back-python/app/services/privileges.py:5` |
| `SERVICE_EDIT` | `app.services` | privilege.SERVICE_EDIT | `back-python/app/services/privileges.py:6` |
| `SKILL_ACCESS` | `app.skill` | privilege.SKILL_ACCESS | `back-python/app/skill/privileges.py:3` |
| `SKILL_ASSIGN` | `app.skill` | privilege.SKILL_ASSIGN | `back-python/app/skill/privileges.py:5` |
| `SKILL_EDIT` | `app.skill` | privilege.SKILL_EDIT | `back-python/app/skill/privileges.py:4` |
| `TOPIC_ACCESS` | `app.topic` | privilege.TOPIC_ACCESS | `back-python/app/topic/privileges.py:3` |
| `TOPIC_EDIT` | `app.topic` | privilege.TOPIC_EDIT | `back-python/app/topic/privileges.py:4` |
| `VOICE_CONFIG_ACCESS` | `app.voice` | privilege.VOICE_CONFIG_ACCESS | `back-python/app/voice/privileges.py:4` |
| `VOICE_CONFIG_EDIT` | `app.voice` | privilege.VOICE_CONFIG_EDIT | `back-python/app/voice/privileges.py:6` |
| `VOICE_HISTORY_ACCESS` | `app.voice` | privilege.VOICE_HISTORY_ACCESS | `back-python/app/voice/privileges.py:1` |
| `VOICE_HISTORY_CONTROL` | `app.voice` | privilege.VOICE_HISTORY_CONTROL | `back-python/app/voice/privileges.py:2` |
| `WORK_ACCESS` | `app.work` | privilege.WORK_ACCESS | `back-python/app/work/privileges.py:5` |
| `WORK_CONFIG_ACCESS` | `app.work` | privilege.WORK_CONFIG_ACCESS | `back-python/app/work/privileges.py:9` |
| `WORK_CONFIG_EDIT` | `app.work` | privilege.WORK_CONFIG_EDIT | `back-python/app/work/privileges.py:11` |
| `WORK_EDIT` | `app.work` | privilege.WORK_EDIT | `back-python/app/work/privileges.py:6` |
| `WORK_PURGE` | `app.work` | privilege.WORK_PURGE | `back-python/app/work/privileges.py:7` |
| `MAIL_ACCESS` | `bridge.mail` | privilege.MAIL_ACCESS | `back-python/bridge/mail/privileges.py:2` |
| `MAIL_EDIT` | `bridge.mail` | privilege.MAIL_EDIT | `back-python/bridge/mail/privileges.py:4` |
| `MANAGE_ASSIGNMENT` | `core.authorize` | privilege.MANAGE_ASSIGNMENT | `back-python/core/authorize/privileges.py:15` |
| `MANAGE_PRIVILEGE` | `core.authorize` | privilege.MANAGE_PRIVILEGE | `back-python/core/authorize/privileges.py:7` |
| `MANAGE_ROLE` | `core.authorize` | privilege.MANAGE_ROLE | `back-python/core/authorize/privileges.py:11` |
| `READ_ASSIGNMENT` | `core.authorize` | privilege.READ_ASSIGNMENT | `back-python/core/authorize/privileges.py:14` |
| `READ_PRIVILEGE` | `core.authorize` | privilege.READ_PRIVILEGE | `back-python/core/authorize/privileges.py:6` |
| `READ_ROLE` | `core.authorize` | privilege.READ_ROLE | `back-python/core/authorize/privileges.py:10` |
| `INSTRUCTION_CONFIG_ACCESS` | `core.params` | privilege.INSTRUCTION_CONFIG_ACCESS | `back-python/core/params/privileges.py:14` |
| `INSTRUCTION_CONFIG_EDIT` | `core.params` | privilege.INSTRUCTION_CONFIG_EDIT | `back-python/core/params/privileges.py:16` |
| `LANGUAGE_CONFIG_ACCESS` | `core.params` | privilege.LANGUAGE_CONFIG_ACCESS | `back-python/core/params/privileges.py:6` |
| `LANGUAGE_CONFIG_EDIT` | `core.params` | privilege.LANGUAGE_CONFIG_EDIT | `back-python/core/params/privileges.py:8` |
| `LOG_CONFIG_ACCESS` | `core.params` | privilege.LOG_CONFIG_ACCESS | `back-python/core/params/privileges.py:18` |
| `LOG_CONFIG_EDIT` | `core.params` | privilege.LOG_CONFIG_EDIT | `back-python/core/params/privileges.py:20` |
| `PARAMS_ACCESS` | `core.params` | privilege.PARAMS_ACCESS | `back-python/core/params/privileges.py:3` |
| `PARAMS_EDIT` | `core.params` | privilege.PARAMS_EDIT | `back-python/core/params/privileges.py:4` |
| `SEARCH_CONFIG_ACCESS` | `core.params` | privilege.SEARCH_CONFIG_ACCESS | `back-python/core/params/privileges.py:10` |
| `SEARCH_CONFIG_EDIT` | `core.params` | privilege.SEARCH_CONFIG_EDIT | `back-python/core/params/privileges.py:12` |
| `TEAM_ACCESS` | `core.team` | privilege.TEAM_ACCESS | `back-python/core/team/privileges.py:1` |
| `TEAM_EDIT` | `core.team` | privilege.TEAM_EDIT | `back-python/core/team/privileges.py:2` |
| `TEAM_MEMBERS_EDIT` | `core.team` | privilege.TEAM_MEMBERS_EDIT | `back-python/core/team/privileges.py:3` |
| `CREATE_USER` | `core.user` | privilege.CREATE_USER | `back-python/core/user/privileges.py:6` |
| `DELETE_USER` | `core.user` | privilege.DELETE_USER | `back-python/core/user/privileges.py:8` |
| `READ_USER` | `core.user` | privilege.READ_USER | `back-python/core/user/privileges.py:5` |
| `UPDATE_USER` | `core.user` | privilege.UPDATE_USER | `back-python/core/user/privileges.py:7` |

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
| `/permissions` | `app/connection` | `front/app/connection/pages/permissions.vue` |
| `/plugin` | `app/plugin` | `front/app/plugin/pages/index.vue` |
| `/process` | `app/process` | `front/app/process/pages/index.vue` |
| `/process/external/:id` | `app/process` | `front/app/process/pages/external/[id].vue` |
| `/process/internal/:code` | `app/process` | `front/app/process/pages/internal/[code].vue` |
| `/process/internal/run/:id` | `app/process` | `front/app/process/pages/internal/run/[id].vue` |
| `/process/new-external` | `app/process` | `front/app/process/pages/new-external.vue` |
| `/process/new-internal` | `app/process` | `front/app/process/pages/new-internal.vue` |
| `/project` | `app/project` | `front/app/project/pages/index.vue` |
| `/project/:id` | `app/project` | `front/app/project/pages/[id].vue` |
| `/project/projects` | `app/project` | `front/app/project/pages/projects.vue` |
| `/project/settings` | `app/project` | `front/app/project/pages/settings.vue` |
| `/services` | `app/index` | `front/app/index/pages/services.vue` |
| `/skill` | `app/skill` | `front/app/skill/pages/index.vue` |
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
| `/work` | `app/index` | `front/app/index/pages/work.vue` |

## Configuration

- Settings déclarés : 39.
- Variables dans `.env.example` : 52.
- Settings sans entrée `.env.example` : —.
- Entrées `.env.example` sans champ direct dans `Settings` : `BROWSER_EXECUTOR_CPUS`, `BROWSER_EXECUTOR_MEMORY_LIMIT`, `DEV_DEBUGPY_PORT`, `DEV_HOST_USER_ID`, `POSTGRES_MODE`, `SSH_EXECUTOR_CPUS`, `SSH_EXECUTOR_MEMORY_LIMIT`, `TZ`, `WEBRTC_TURN_CPUS`, `WEBRTC_TURN_IMAGE`, `WEBRTC_TURN_MAX_PORT`, `WEBRTC_TURN_MEMORY_LIMIT`, `WEBRTC_TURN_MIN_PORT`.
