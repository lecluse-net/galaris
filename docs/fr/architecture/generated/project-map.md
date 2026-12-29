<p align="right"><strong>Français</strong> · <a href="../../../en/architecture/generated/project-map.md">English</a></p>

# Cartographie générée de Galaris

> Généré par `tooling/documentation/project_context.py`. Ne pas modifier à la main.

Cette vue est un index statique du code, pas une spécification métier. Les contrats et
tests restent l’autorité sur le comportement.

## Résumé

- 76 modules backend déclarés ;
- 39 modules frontend déclarés ;
- 793 arêtes de dépendance backend ;
- 239 arêtes de dépendance frontend ;
- 468 arêtes entre domaines `app`/`bridge` ;
- 123 paires de domaines directement bidirectionnelles ;
- 1 composantes fortement connexes ;
- 0 paires frontend directement bidirectionnelles ;
- 882 handlers HTTP/WebSocket détectés ;
- 249 tables DbAdmin détectées ;
- 219 outils MCP natifs détectés ;
- 66 pages Vue détectées.

## Modules backend

| Module | Couche | Conditionnel | Existe | Fichiers Rust |
|---|---|---:|---:|---|
| `core.dbadmin` | core | non | oui | `backup.rs`, `contraction.rs`, `contraction_tests.rs`, `dataset.rs`, `dataset_schedule.rs`, `diagnostics.rs`, `directory.rs`, `internal_secrets.rs`, `maintenance.rs`, `mod.rs`, `model.rs`, `model_objects_tests.rs`, `module_actions.rs`, `reference.rs`, `replication.rs`, `roles.rs`, `row_security_tests.rs`, `schema_projection.rs`, `table.rs`, `triggers.rs`, `volume.rs` |
| `core.params` | core | non | oui | `administration.rs`, `crypto.rs`, `definitions.rs`, `mod.rs`, `models.rs`, `privileges.rs`, `prompt.rs`, `routes.rs`, `store.rs`, `web_push.rs` |
| `core.user` | core | non | oui | `accounts.rs`, `avatars.rs`, `bearer.rs`, `directory.rs`, `invitations.rs`, `lifecycle.rs`, `login.rs`, `mfa.rs`, `mod.rs`, `models.rs`, `password.rs`, `privileges.rs`, `session_reads.rs`, `sessions.rs`, `smtp.rs`, `tokens.rs` |
| `core.authorize` | core | non | oui | `access_observer_tests.rs`, `accessors.rs`, `account_assignments.rs`, `audience.rs`, `catalogue.rs`, `catalogue_admin.rs`, `default_lists.rs`, `migration.rs`, `mod.rs`, `models.rs`, `privileges.rs` |
| `core.team` | core | non | oui | `administration.rs`, `catalogue.rs`, `mod.rs`, `models.rs`, `privileges.rs`, `tests.rs`, `user_memberships.rs` |
| `core.storage` | core | non | oui | `compose.rs`, `disk.rs`, `identity.rs`, `image.rs`, `lifecycle.rs`, `mod.rs`, `models.rs`, `registry.rs`, `sealed.rs` |
| `app.incident` | app | non | oui | `agent_run.rs`, `capture.rs`, `inspection.rs`, `mod.rs`, `models.rs`, `observation.rs`, `privileges.rs`, `read.rs`, `retention.rs`, `router.rs`, `sanitizer.rs` |
| `app.services` | app | non | oui | `administration.rs`, `agent_admin_request.rs`, `agent_capabilities.rs`, `agent_connections.rs`, `assistant_installation.rs`, `authorization_read.rs`, `authorization_read_router.rs`, `authorization_views.rs`, `builtin_calendar.rs`, `builtin_console.rs`, `builtin_documentation.rs`, `calendar.rs`, `catalog_icon.rs`, `catalog_validation.rs`, `configuration_fields.rs`, `context_revocation.rs`, `conversation_policy_migration.rs`, `deferred.rs`, `definition_update.rs`, `delegated_connections.rs`, `delegated_definition.rs`, `discovery.rs`, `external_mcp.rs`, `global_policy.rs`, `inventory_router.rs`, `legacy_service_administration.rs`, `legacy_service_families.rs`, `legacy_service_migration.rs`, `legacy_service_names.rs`, `legacy_work_policies.rs`, `management_read.rs`, `mandatory.rs`, `mod.rs`, `models.rs`, `naming_migration.rs`, `native_capabilities.rs`, `parameter_schema.rs`, `persisted_tool_call.rs`, `privileges.rs`, `protocol_catalogue.rs`, `rest.rs`, `runtime_authorizations.rs`, `runtime_grants.rs`, `runtime_permissions.rs`, `service_catalogue.rs`, `service_change.rs`, `service_detail.rs`, `service_reads.rs`, `setup_status.rs`, `team_directory.rs`, `tools.rs` |
| `app.plugin` | app | non | oui | `archive.rs`, `catalogue.rs`, `maintenance.rs`, `manifest.rs`, `mod.rs`, `models.rs`, `operations.rs`, `presets.rs`, `privileges.rs`, `provider.rs`, `provider_tests.rs`, `registry.rs`, `router.rs`, `samples.rs` |
| `app.documentation` | app | non | oui | `catalogue.rs`, `corpus.rs`, `indexing.rs`, `mod.rs`, `models.rs`, `readiness.rs`, `search.rs`, `snapshots.rs`, `tests.rs` |
| `app.agent` | app | non | oui | `archive.rs`, `avatar.rs`, `creation.rs`, `dbadmin.rs`, `defaults.rs`, `dialogue.rs`, `directory.rs`, `edit.rs`, `entities.rs`, `management_read.rs`, `manager_transfer.rs`, `memory_source.rs`, `mod.rs`, `models.rs`, `openai.rs`, `preparation.rs`, `privileges.rs`, `prompts.rs`, `service.rs`, `setup_status.rs`, `share_directory.rs`, `team_membership.rs` |
| `app.share` | app | non | oui | `cache.rs`, `mod.rs`, `models.rs`, `policy.rs` |
| `app.harness` | app | non | oui | `checkpoint.rs`, `contracts.rs`, `decision.rs`, `events.rs`, `inference.rs`, `mod.rs`, `native_skills.rs`, `structured_output.rs` |
| `app.harnesses` | app | non | oui | `administration.rs`, `catalogue.rs`, `changes.rs`, `configuration.rs`, `dbadmin.rs`, `endpoints.rs`, `external.rs`, `mod.rs`, `models.rs`, `privileges.rs`, `router.rs` |
| `app.connection` | app | non | oui | `account_params.rs`, `administration.rs`, `agent_change.rs`, `authorization.rs`, `calendar_oauth.rs`, `capabilities.rs`, `delegated_catalogue.rs`, `diagnostics.rs`, `initial_grants.rs`, `management_read.rs`, `management_write.rs`, `mcp_oauth.rs`, `messenger_account.rs`, `metadata.rs`, `mod.rs`, `models.rs`, `oauth.rs`, `parameters.rs`, `policy_router.rs`, `privileges.rs`, `refresh.rs`, `resources.rs`, `runtime.rs`, `singleton_migration.rs` |
| `app.calendar` | app | non | oui | `dbadmin.rs`, `diagnostics.rs`, `dispatch.rs`, `event_commands.rs`, `event_read.rs`, `event_store.rs`, `execution_read.rs`, `feed_commands.rs`, `feeds.rs`, `ical.rs`, `ical_wire.rs`, `journal.rs`, `legacy_task_admissions.rs`, `mcp.rs`, `mod.rs`, `models.rs`, `privileges.rs`, `provider_codec.rs`, `resources.rs`, `router.rs`, `sync.rs` |
| `app.skill` | app | non | oui | `archives.rs`, `authorization.rs`, `change.rs`, `files.rs`, `learning.rs`, `mcp.rs`, `metadata.rs`, `migration.rs`, `mod.rs`, `models.rs`, `ownership.rs`, `personal.rs`, `privileges.rs`, `router.rs`, `runtime.rs`, `seed.rs`, `service.rs`, `storage.rs` |
| `app.webhook` | app | non | oui | `mod.rs` |
| `app.llm` | app | non | oui | `analysis_read.rs`, `audio_transport.rs`, `budget_router.rs`, `call_read.rs`, `call_reconciliation.rs`, `call_router.rs`, `chat_dictation.rs`, `chat_proxy.rs`, `chat_speech.rs`, `codex_accounts.rs`, `configured_embeddings.rs`, `configured_models.rs`, `contact.rs`, `context_warning.rs`, `cost.rs`, `decision_execution.rs`, `decision_router.rs`, `discovery.rs`, `document_summary.rs`, `embedded_anthropic.rs`, `embedded_limit.rs`, `embedded_receipts.rs`, `embedding.rs`, `embedding_router.rs`, `event_retention.rs`, `fixture_catalog.rs`, `inference_router.rs`, `mod.rs`, `model_admission.rs`, `models.rs`, `personal_audio.rs`, `personal_preferences.rs`, `privileges.rs`, `process.rs`, `profile_admin.rs`, `profile_selection.rs`, `provider_admin.rs`, `provider_capacity.rs`, `provider_catalog.rs`, `provider_catalog_index.rs`, `provider_pricing.rs`, `provider_resources.rs`, `provider_router.rs`, `provider_seed.rs`, `provider_signed.rs`, `provider_specialized.rs`, `rig.rs`, `run_usage.rs`, `setup_status.rs`, `speech_transport.rs`, `store.rs`, `trace_retention.rs`, `video_output_migration.rs`, `worker.rs` |
| `app.topic` | app | non | oui | `catalogue.rs`, `change.rs`, `content.rs`, `edit.rs`, `mod.rs`, `models.rs`, `privileges.rs`, `read.rs`, `resources.rs`, `router.rs`, `tools.rs` |
| `app.document` | app | non | oui | `agent_library.rs`, `attachment_metadata.rs`, `browse_references.rs`, `chart.rs`, `chat.rs`, `classification.rs`, `create.rs`, `data_lifecycle.rs`, `data_query.rs`, `deletion.rs`, `export_pdf.rs`, `file_browser.rs`, `file_change.rs`, `file_search.rs`, `folder_collections.rs`, `format_migration.rs`, `formats.rs`, `goal_tracking.rs`, `human_memory.rs`, `import.rs`, `library.rs`, `library_facets.rs`, `library_keywords.rs`, `link_card.rs`, `live_acl.rs`, `logical_folder.rs`, `managed_write.rs`, `manager_projection.rs`, `mcp_reads.rs`, `mcp_share.rs`, `mindmap_summary.rs`, `mod.rs`, `models.rs`, `owner_options.rs`, `ownership.rs`, `plugin_content.rs`, `privilege_migration.rs`, `privileges.rs`, `projection.rs`, `realtime.rs`, `references.rs`, `resource_cleanup.rs`, `safety.rs`, `sharing_level.rs`, `sharing_reads.rs`, `source.rs`, `summary.rs`, `summary_http.rs`, `summary_source.rs`, `text_attachments.rs`, `text_attachments_test.rs`, `text_edit.rs`, `thumbnail.rs`, `topic_assignment.rs`, `topic_catalogue.rs`, `work_files.rs` |
| `app.memory` | app | non | oui | `access.rs`, `acquisition.rs`, `browse.rs`, `catalogue_projection.rs`, `catalogue_titles.rs`, `cleanup_journal.rs`, `cleanup_runtime.rs`, `companions.rs`, `contact_projection.rs`, `deduplication.rs`, `file_search.rs`, `finding_router.rs`, `findings.rs`, `forgetting.rs`, `graph_expand.rs`, `graph_resources.rs`, `graph_roots.rs`, `graph_state.rs`, `indexing.rs`, `item_router.rs`, `items.rs`, `lab_recall.rs`, `legacy_cleanup.rs`, `library_state.rs`, `link_reconciliation.rs`, `link_router.rs`, `links.rs`, `managed_cleanup.rs`, `media_analysis.rs`, `metrics.rs`, `mod.rs`, `models.rs`, `privileges.rs`, `projection.rs`, `realtime.rs`, `rebuild.rs`, `recall.rs`, `reference_integrity.rs`, `round_context.rs`, `router.rs`, `storage_retention.rs`, `topic_projection.rs` |
| `app.contact` | app | non | oui | `acquisition.rs`, `books.rs`, `carddav.rs`, `comparison.rs`, `coordinates.rs`, `directory.rs`, `directory_resources.rs`, `discovery.rs`, `edits.rs`, `forget_http.rs`, `forgetting.rs`, `keys.rs`, `mail_key.rs`, `mcp.rs`, `merge.rs`, `mod.rs`, `models.rs`, `phone_key.rs`, `privileges.rs`, `reachable.rs`, `reconciliation.rs`, `reference.rs`, `resources.rs`, `router.rs` |
| `app.dream` | app | non | oui | `actions.rs`, `events.rs`, `findings.rs`, `live.rs`, `manual.rs`, `media.rs`, `mod.rs`, `models.rs`, `monitoring.rs`, `privileges.rs`, `receipts.rs`, `scheduler.rs`, `source_admission.rs`, `structure.rs`, `thumbnail.rs`, `topic.rs` |
| `app.work` | app | non | oui | `collaboration.rs`, `control.rs`, `dbadmin.rs`, `execution.rs`, `file_links.rs`, `goal_outcome.rs`, `inference.rs`, `legacy_dispatch.rs`, `legacy_recovery.rs`, `mod.rs`, `models.rs`, `native_budget.rs`, `native_control.rs`, `native_cost.rs`, `native_create.rs`, `native_edit.rs`, `native_plan.rs`, `native_read.rs`, `native_recovery.rs`, `native_retention.rs`, `native_router.rs`, `native_text.rs`, `native_timing.rs`, `privileges.rs`, `process_await_tests.rs`, `process_origin.rs`, `progress.rs`, `project.rs`, `realtime.rs`, `replacement_worker.rs`, `resources.rs`, `result_content.rs`, `scheduled_admission.rs`, `scheduled_status.rs`, `service_deleted.rs`, `skill_admission.rs` |
| `app.goal` | app | non | oui | `agenda.rs`, `cadence.rs`, `calendar.rs`, `categories.rs`, `commands.rs`, `cycles.rs`, `forced_work.rs`, `judgement.rs`, `manual_run.rs`, `mcp.rs`, `memory_source.rs`, `mod.rs`, `models.rs`, `privileges.rs`, `process.rs`, `read.rs`, `referrers.rs`, `resources.rs`, `retrospective.rs`, `router.rs`, `schedule.rs`, `terminal.rs`, `windows.rs` |
| `app.project` | app | non | oui | `access_events.rs`, `attachments.rs`, `dbadmin.rs`, `journal.rs`, `mcp.rs`, `mod.rs`, `models.rs`, `observations.rs`, `privileges.rs`, `projects.rs`, `read.rs`, `relations.rs`, `resources.rs`, `router.rs`, `tests.rs`, `write.rs` |
| `app.dashboard` | app | non | oui | `calendar.rs`, `mod.rs`, `privileges.rs`, `router.rs`, `service.rs` |
| `app.lab` | app | non | oui | `catalogue.rs`, `datasets.rs`, `from_execution.rs`, `from_message.rs`, `from_source.rs`, `mcp.rs`, `mod.rs`, `models.rs`, `operations.rs`, `privileges.rs`, `process_campaign.rs`, `repeatability.rs`, `routes.rs`, `scheduler.rs`, `sources.rs`, `statistics.rs`, `work.rs`, `worker.rs` |
| `app.messenger` | app | non | oui | `archived_accounts.rs`, `catalogue.rs`, `choices.rs`, `clarification.rs`, `contact_rebuild.rs`, `decisions.rs`, `diagnostics.rs`, `directory.rs`, `download.rs`, `external_delivery.rs`, `external_ingress.rs`, `file_browser.rs`, `inbound_work.rs`, `interaction_answer.rs`, `listeners.rs`, `mod.rs`, `models.rs`, `native_events.rs`, `native_history.rs`, `native_input.rs`, `native_preferences.rs`, `native_read_marker.rs`, `native_recipients.rs`, `native_reply.rs`, `native_resources.rs`, `native_room.rs`, `native_room_list.rs`, `privileges.rs`, `process_choices.rs`, `remote.rs`, `requests.rs`, `router.rs`, `service_deleted.rs`, `setup_status.rs`, `topics.rs`, `unread.rs` |
| `app.chat` | app | non | oui | `access.rs`, `active_agents.rs`, `activity_router.rs`, `calls.rs`, `context.rs`, `conversation_migration.rs`, `deep_router.rs`, `desktop_screen.rs`, `history_router.rs`, `inbox_router.rs`, `interaction_router.rs`, `message_router.rs`, `mod.rs`, `models.rs`, `preference_router.rs`, `preferences.rs`, `privileges.rs`, `push_delivery.rs`, `push_router.rs`, `push_service.rs`, `push_wire.rs`, `push_worker.rs`, `read_marker_router.rs`, `realtime.rs`, `recipients_router.rs`, `room_list_router.rs`, `room_router.rs`, `room_work.rs`, `speech_status.rs`, `storage_reconciliation.rs` |
| `app.conversation` | app | non | oui | `activity.rs`, `approval_wait.rs`, `deep_checkout.rs`, `deep_control.rs`, `deep_text_admission.rs`, `deep_tools.rs`, `execution.rs`, `external_text_admission.rs`, `image_input.rs`, `inference.rs`, `inspection.rs`, `mod.rs`, `models.rs`, `monitoring.rs`, `privileges.rs`, `process_notifications.rs`, `resources.rs`, `round_control.rs`, `rounds.rs`, `routing.rs`, `text_admission.rs`, `work_command.rs`, `work_notifications.rs` |
| `app.browser` | app | non | oui | `mod.rs`, `network.rs`, `privileges.rs`, `render.rs`, `session.rs`, `tests.rs` |
| `app.image` | app | non | oui | `analysis.rs`, `dimensions.rs`, `generation.rs`, `mod.rs`, `native.rs`, `pdf.rs` |
| `app.audio` | app | non | oui | `mod.rs`, `normalization.rs`, `privileges.rs`, `transcription.rs` |
| `app.onboarding` | app | non | oui | `mod.rs`, `overview.rs`, `router.rs` |
| `app.voice` | app | non | oui | `browser.rs`, `deletion.rs`, `hangup.rs`, `history.rs`, `history_notice.rs`, `legacy_service_migration.rs`, `listeners.rs`, `mod.rs`, `models.rs`, `ownership.rs`, `privileges.rs`, `realtime.rs`, `response_gate.rs` |
| `app.file_share` | app | non | oui | `access.rs`, `agent_directory.rs`, `analysis.rs`, `archive_read.rs`, `browser.rs`, `catalogue_binding.rs`, `catalogue_probe.rs`, `catalogue_resources.rs`, `chat_image.rs`, `connected.rs`, `console_browser.rs`, `console_proof.rs`, `creation.rs`, `directory_receipts.rs`, `directory_search.rs`, `discovery.rs`, `documentation_navigation.rs`, `documentation_read.rs`, `documentation_uri.rs`, `downloads.rs`, `file_access.rs`, `goal_directory.rs`, `index_graph.rs`, `index_search.rs`, `indexing.rs`, `input_sources.rs`, `managed.rs`, `media.rs`, `media_admission.rs`, `media_console.rs`, `media_release.rs`, `mod.rs`, `models.rs`, `observations.rs`, `operation_memos.rs`, `pdf.rs`, `pdf_insights.rs`, `personal.rs`, `plugin_files.rs`, `privileges.rs`, `process_directory.rs`, `resource_directory.rs`, `skill_directory.rs`, `test_support.rs`, `tools.rs`, `uploads.rs` |
| `app.dataset` | app | non | oui | `mod.rs`, `privileges.rs`, `router.rs` |
| `app.console` | app | non | oui | `accounts.rs`, `bound.rs`, `credentials.rs`, `deployment.rs`, `files.rs`, `keys.rs`, `legacy.rs`, `manager.rs`, `mod.rs`, `models.rs`, `native.rs`, `privileges.rs`, `provision.rs`, `router.rs`, `sftp.rs`, `transport.rs` |
| `app.code` | app | non | oui | `checkout.rs`, `displays.rs`, `editor.rs`, `editor_configuration.rs`, `mod.rs`, `models.rs`, `presentation.rs`, `privileges.rs`, `repositories.rs`, `resources.rs` |
| `app.process` | app | non | oui | `agent_call.rs`, `bpmn_document_ports.rs`, `bpmn_legacy_activities.rs`, `bpmn_legacy_actors.rs`, `bpmn_legacy_calls.rs`, `bpmn_legacy_collections.rs`, `bpmn_legacy_human.rs`, `bpmn_legacy_timers.rs`, `bpmn_legacy_variables.rs`, `bpmn_linear_compiler.rs`, `browser.rs`, `call_targets.rs`, `catalogue.rs`, `children.rs`, `collaborations.rs`, `decisions.rs`, `definition_archive.rs`, `definition_detail.rs`, `definition_history.rs`, `definition_list.rs`, `definition_maintenance.rs`, `definition_owner.rs`, `definition_store.rs`, `definition_validation.rs`, `definition_write.rs`, `document_format_migration.rs`, `engine_services.rs`, `execution_plan.rs`, `export.rs`, `external_admission.rs`, `external_callback.rs`, `external_cancel.rs`, `external_definitions.rs`, `external_discovery.rs`, `external_dispatch.rs`, `external_edits.rs`, `external_refresh.rs`, `external_sync.rs`, `external_worker.rs`, `human_requests.rs`, `internal_activities.rs`, `internal_files.rs`, `internal_metrics.rs`, `internal_nodes.rs`, `lab.rs`, `lab_simulation.rs`, `launch_files.rs`, `legacy_graph.rs`, `mcp.rs`, `memory_output.rs`, `message_flows.rs`, `metrics.rs`, `mod.rs`, `models.rs`, `native_launch.rs`, `native_retry.rs`, `operations.rs`, `people.rs`, `privileges.rs`, `provenance.rs`, `python_runner.rs`, `realtime.rs`, `references.rs`, `replacement.rs`, `resource_options.rs`, `resources.rs`, `rest_activities.rs`, `rest_start.rs`, `retention.rs`, `run_access.rs`, `run_delete.rs`, `run_download.rs`, `run_events.rs`, `run_inputs.rs`, `run_list.rs`, `run_router.rs`, `scheduled_admission.rs`, `scheduled_control.rs`, `scheduled_definition.rs`, `scheduled_run_router.rs`, `scheduled_status.rs`, `scheduled_worker.rs`, `setup_status.rs`, `sharing_router.rs`, `signal_deliveries.rs`, `signal_starts.rs`, `simulation.rs`, `variable_content.rs`, `variable_history.rs` |
| `app.multimedia` | app | non | oui | `admission.rs`, `analysis.rs`, `analysis_transport.rs`, `contracts.rs`, `coordinator.rs`, `download.rs`, `durable_principal.rs`, `mod.rs`, `models.rs`, `native_effects.rs`, `permit.rs`, `provider.rs`, `router.rs`, `store.rs`, `tests.rs` |
| `app.mcp` | app | non | oui | `arguments.rs`, `credentials.rs`, `documentation.rs`, `file_directory.rs`, `mod.rs`, `models.rs`, `native.rs`, `principal.rs`, `privileges.rs`, `system.rs`, `tests.rs`, `tokens.rs`, `tools.rs`, `transport.rs` |
| `bridge.n8n` | bridge | non | oui | `client.rs`, `configuration.rs`, `engine.rs`, `mod.rs`, `tests.rs` |
| `bridge.code_server` | bridge | non | oui | `mod.rs` |
| `bridge.mail` | bridge | non | oui | `administration.rs`, `admission.rs`, `agent.rs`, `approval_notifications.rs`, `browser.rs`, `dbadmin.rs`, `diagnostic.rs`, `imap.rs`, `indexed.rs`, `journal.rs`, `mod.rs`, `models.rs`, `personal.rs`, `privileges.rs`, `smtp.rs` |
| `bridge.calendar` | bridge | non | oui | `caldav.rs`, `carddav.rs`, `mod.rs`, `monitor.rs`, `rest.rs`, `transport.rs` |
| `bridge.one_bot` | bridge | non | oui | `directory.rs`, `mod.rs` |
| `bridge.matrix` | bridge | non | oui | `directory.rs`, `incoming.rs`, `mod.rs`, `response.rs`, `voice.rs` |
| `bridge.nextcloud` | bridge | non | oui | `directory.rs`, `history.rs`, `mod.rs`, `talk.rs`, `webdav.rs` |
| `bridge.samba` | bridge | non | oui | `client.rs`, `mod.rs` |
| `bridge.telegram` | bridge | non | oui | `inbound.rs`, `live.rs`, `mod.rs`, `outbound.rs`, `polling.rs` |
| `bridge.whatsapp` | bridge | non | oui | `archive.rs`, `mod.rs`, `receive.rs`, `response.rs`, `verification.rs` |
| `bridge.openrouter` | bridge | non | oui | `generation.rs`, `mod.rs`, `native_image.rs` |
| `bridge.systemone` | bridge | non | oui | `decision_tests.rs`, `mod.rs` |
| `bridge.mammouth` | bridge | non | oui | `mod.rs`, `native_image.rs` |
| `bridge.openai` | bridge | non | oui | `mod.rs`, `native_image.rs`, `realtime.rs` |
| `bridge.anthropic` | bridge | non | oui | `mod.rs` |
| `bridge.deepseek` | bridge | non | oui | `mod.rs` |
| `bridge.fireworks` | bridge | non | oui | `mod.rs`, `native_image.rs` |
| `bridge.groq` | bridge | non | oui | `mod.rs` |
| `bridge.mistral` | bridge | non | oui | `mod.rs` |
| `bridge.models_dev` | bridge | non | oui | `catalog.rs`, `mod.rs` |
| `bridge.together` | bridge | non | oui | `mod.rs` |
| `bridge.cerebras` | bridge | non | oui | `mod.rs`, `tests.rs` |
| `bridge.google` | bridge | non | oui | `mod.rs`, `native_image.rs` |
| `bridge.xai` | bridge | non | oui | `mod.rs` |
| `bridge.nvidia` | bridge | non | oui | `mod.rs` |
| `bridge.huggingface` | bridge | non | oui | `audio.rs`, `embeddings.rs`, `mod.rs`, `native_image.rs` |
| `bridge.cohere` | bridge | non | oui | `mod.rs` |
| `bridge.perplexity` | bridge | non | oui | `mod.rs` |
| `bridge.elevenlabs` | bridge | non | oui | `generation.rs`, `mod.rs`, `realtime.rs`, `speech.rs` |
| `bridge.sunoapi` | bridge | non | oui | `generation.rs`, `mod.rs` |
| `bridge.azure_speech` | bridge | non | oui | `mod.rs` |
| `bridge.ollama` | bridge | non | oui | `mod.rs` |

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
| `app/connection` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `services`, `stores` | 7 |
| `app/calendar` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `presentation.ts`, `services`, `stores` | 1 |
| `app/skill` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `services`, `stores` | 1 |
| `app/llm` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `presentation.ts`, `services`, `stores` | 3 |
| `app/work` | oui | `components`, `i18n.ts`, `navigation.ts`, `services`, `stores` | 0 |
| `app/conversation` | oui | `components`, `i18n.ts`, `services` | 0 |
| `app/chat` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `services`, `stores` | 1 |
| `app/voice` | oui | `components`, `i18n.ts`, `services` | 0 |
| `app/dream` | oui | `components`, `i18n.ts`, `navigation.ts`, `pages`, `services` | 1 |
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
| `bridge/systemone` | oui | `i18n.ts` | 0 |

## Dépendances backend inter-modules

| Source | Cible | Fichiers |
|---|---|---|
| `app.agent` | `app.connection` | `back/app/agent/creation.rs`, `back/app/agent/directory/management/references.rs`, `back/app/agent/prompts.rs` |
| `app.agent` | `app.console` | `back/app/agent/creation.rs` |
| `app.agent` | `app.dispatch` | `back/app/agent/edit.rs`, `back/app/agent/execution/observe.rs` |
| `app.agent` | `app.document` | `back/app/agent/directory/management/portrait.rs`, `back/app/agent/directory/management/references.rs`, `back/app/agent/edit.rs` |
| `app.agent` | `app.file_share` | `back/app/agent/directory/management/portrait.rs` |
| `app.agent` | `app.harness` | `back/app/agent/directory.rs`, `back/app/agent/execution/direct.rs`, `back/app/agent/execution/observe.rs` |
| `app.agent` | `app.harnesses` | `back/app/agent/creation.rs`, `back/app/agent/directory/management.rs`, `back/app/agent/execution/profile.rs` |
| `app.agent` | `app.image` | `back/app/agent/avatar/generation.rs` |
| `app.agent` | `app.llm` | `back/app/agent/creation/preferences.rs`, `back/app/agent/execution/benchmark/worker_stream.rs`, `back/app/agent/execution/direct.rs`, `back/app/agent/execution/media.rs`, `back/app/agent/execution/mod.rs`, `back/app/agent/execution/owned.rs` |
| `app.agent` | `app.memory` | `back/app/agent/archive.rs`, `back/app/agent/creation.rs`, `back/app/agent/edit.rs`, `back/app/agent/team_membership.rs` |
| `app.agent` | `app.process` | `back/app/agent/openai.rs` |
| `app.agent` | `app.services` | `back/app/agent/directory/management.rs`, `back/app/agent/preparation/catalogue.rs` |
| `app.agent` | `app.share` | `back/app/agent/share_directory.rs` |
| `app.agent` | `app.signals` | `back/app/agent/execution/observe.rs` |
| `app.agent` | `app.skill` | `back/app/agent/directory/management/profile_edit.rs`, `back/app/agent/directory/management/references.rs`, `back/app/agent/edit.rs` |
| `app.agent` | `bridge.openai` | `back/app/agent/execution/media.rs` |
| `app.agent` | `core.allocation_capacity` | `back/app/agent/avatar.rs` |
| `app.agent` | `core.authorize` | `back/app/agent/dialogue.rs`, `back/app/agent/execution/control.rs`, `back/app/agent/execution/direct.rs` |
| `app.agent` | `core.dbadmin` | `back/app/agent/dbadmin.rs`, `back/app/agent/models.rs` |
| `app.agent` | `core.events` | `back/app/agent/archive.rs`, `back/app/agent/avatar/generation.rs`, `back/app/agent/preparation/catalogue.rs` |
| `app.agent` | `core.http` | `back/app/agent/creation/editorial.rs`, `back/app/agent/management_read.rs`, `back/app/agent/manager_transfer.rs` |
| `app.agent` | `core.params` | `back/app/agent/defaults.rs`, `back/app/agent/directory/management.rs`, `back/app/agent/directory/management/references.rs`, `back/app/agent/openai.rs`, `back/app/agent/prompts.rs` |
| `app.agent` | `core.storage` | `back/app/agent/directory/management/portrait.rs` |
| `app.agent` | `core.store` | `back/app/agent/preparation/titles.rs`, `back/app/agent/service.rs` |
| `app.agent` | `core.team` | `back/app/agent/creation/preferences.rs`, `back/app/agent/team_membership.rs` |
| `app.agent` | `core.tls` | `back/app/agent/execution/benchmark/worker_stream.rs` |
| `app.agent` | `core.user` | `back/app/agent/directory/management/options.rs`, `back/app/agent/directory/management/profile_edit.rs`, `back/app/agent/directory/management/references.rs`, `back/app/agent/execution/direct.rs`, `back/app/agent/manager_transfer.rs` |
| `app.audio` | `core.allocation_capacity` | `back/app/audio/mod.rs` |
| `app.browser` | `app.connection` | `back/app/browser/mod.rs` |
| `app.browser` | `app.file_share` | `back/app/browser/session.rs` |
| `app.browser` | `app.work` | `back/app/browser/session.rs` |
| `app.browser` | `core.http` | `back/app/browser/render.rs` |
| `app.browser` | `core.params` | `back/app/browser/render.rs` |
| `app.browser` | `core.storage` | `back/app/browser/session.rs` |
| `app.browser` | `core.websocket` | `back/app/browser/session/owners.rs` |
| `app.calendar` | `app.agent` | `back/app/calendar/event_read.rs`, `back/app/calendar/router.rs` |
| `app.calendar` | `app.connection` | `back/app/calendar/event_store.rs`, `back/app/calendar/feeds.rs`, `back/app/calendar/mcp/slots.rs` |
| `app.calendar` | `app.contact` | `back/app/calendar/mcp/change.rs` |
| `app.calendar` | `app.memory` | `back/app/calendar/mcp.rs` |
| `app.calendar` | `app.process` | `back/app/calendar/event_read.rs`, `back/app/calendar/mcp/change.rs`, `back/app/calendar/mcp/enabled.rs` |
| `app.calendar` | `app.services` | `back/app/calendar/feeds.rs`, `back/app/calendar/journal.rs`, `back/app/calendar/mcp.rs`, `back/app/calendar/router.rs` |
| `app.calendar` | `app.signals` | `back/app/calendar/dispatch.rs`, `back/app/calendar/sync.rs` |
| `app.calendar` | `app.work` | `back/app/calendar/event_store.rs` |
| `app.calendar` | `bridge.calendar` | `back/app/calendar/diagnostics.rs`, `back/app/calendar/feeds.rs`, `back/app/calendar/sync.rs`, `back/app/calendar/sync/progress.rs` |
| `app.calendar` | `core.allocation_capacity` | `back/app/calendar/ical.rs` |
| `app.calendar` | `core.dbadmin` | `back/app/calendar/dbadmin.rs`, `back/app/calendar/legacy_task_admissions.rs`, `back/app/calendar/mod.rs`, `back/app/calendar/models.rs` |
| `app.calendar` | `core.events` | `back/app/calendar/event_commands.rs`, `back/app/calendar/feed_commands.rs`, `back/app/calendar/sync.rs` |
| `app.calendar` | `core.health` | `back/app/calendar/dispatch.rs`, `back/app/calendar/sync.rs` |
| `app.calendar` | `core.http` | `back/app/calendar/diagnostics.rs`, `back/app/calendar/mod.rs` |
| `app.calendar` | `core.params` | `back/app/calendar/execution_read.rs` |
| `app.calendar` | `core.store` | `back/app/calendar/router.rs` |
| `app.calendar` | `core.websocket` | `back/app/calendar/dispatch.rs`, `back/app/calendar/sync.rs` |
| `app.chat` | `app.agent` | `back/app/chat/history_router/panels.rs`, `back/app/chat/recipients_router.rs`, `back/app/chat/recipients_router/presentation.rs`, `back/app/chat/room_list_router.rs` |
| `app.chat` | `app.code` | `back/app/chat/realtime.rs` |
| `app.chat` | `app.conversation` | `back/app/chat/active_agents.rs`, `back/app/chat/activity_router.rs`, `back/app/chat/history_router/panels.rs` |
| `app.chat` | `app.dispatch` | `back/app/chat/message_router.rs` |
| `app.chat` | `app.document` | `back/app/chat/realtime.rs` |
| `app.chat` | `app.file_share` | `back/app/chat/desktop_screen/consent.rs`, `back/app/chat/message_router.rs` |
| `app.chat` | `app.goal` | `back/app/chat/message_router.rs` |
| `app.chat` | `app.harness` | `back/app/chat/message_router/draft.rs` |
| `app.chat` | `app.harnesses` | `back/app/chat/message_router.rs` |
| `app.chat` | `app.messenger` | `back/app/chat/access.rs`, `back/app/chat/calls.rs`, `back/app/chat/desktop_screen.rs`, `back/app/chat/history_router/files.rs`, `back/app/chat/history_router/panels.rs`, `back/app/chat/inbox_router.rs`, `back/app/chat/message_router.rs`, `back/app/chat/message_router/draft.rs`, `back/app/chat/message_router/draft/upload.rs`, `back/app/chat/preference_router/identities.rs`, `back/app/chat/preferences.rs`, `back/app/chat/push_worker.rs`, `back/app/chat/read_marker_router.rs`, `back/app/chat/realtime.rs`, `back/app/chat/room_list_router.rs`, `back/app/chat/storage_reconciliation.rs` |
| `app.chat` | `app.process` | `back/app/chat/history_router/panels.rs` |
| `app.chat` | `app.services` | `back/app/chat/desktop_screen.rs`, `back/app/chat/desktop_screen/consent.rs`, `back/app/chat/realtime.rs` |
| `app.chat` | `app.signals` | `back/app/chat/desktop_screen/session.rs`, `back/app/chat/push_worker.rs` |
| `app.chat` | `app.topic` | `back/app/chat/message_router.rs` |
| `app.chat` | `app.voice` | `back/app/chat/calls/audio.rs`, `back/app/chat/calls/incoming.rs`, `back/app/chat/message_router.rs`, `back/app/chat/recipients_router/calls.rs` |
| `app.chat` | `app.work` | `back/app/chat/interaction_router/answer.rs`, `back/app/chat/message_router.rs` |
| `app.chat` | `bridge.mail` | `back/app/chat/interaction_router/answer.rs` |
| `app.chat` | `bridge.openai` | `back/app/chat/calls/audio.rs`, `back/app/chat/calls/incoming.rs` |
| `app.chat` | `core.allocation_capacity` | `back/app/chat/desktop_screen.rs` |
| `app.chat` | `core.authorize` | `back/app/chat/interaction_router/answer.rs` |
| `app.chat` | `core.dbadmin` | `back/app/chat/conversation_migration.rs`, `back/app/chat/models.rs` |
| `app.chat` | `core.events` | `back/app/chat/deep_router.rs`, `back/app/chat/message_router/draft.rs`, `back/app/chat/room_router.rs` |
| `app.chat` | `core.http` | `back/app/chat/desktop_screen.rs`, `back/app/chat/mod.rs`, `back/app/chat/room_list_router.rs`, `back/app/chat/room_work.rs` |
| `app.chat` | `core.outbound_https` | `back/app/chat/history_router/previews/image.rs` |
| `app.chat` | `core.params` | `back/app/chat/desktop_screen/consent.rs`, `back/app/chat/message_router.rs`, `back/app/chat/push_service.rs`, `back/app/chat/push_wire.rs` |
| `app.chat` | `core.storage` | `back/app/chat/desktop_screen/consent.rs`, `back/app/chat/history_router/files.rs`, `back/app/chat/history_router/previews.rs`, `back/app/chat/message_router.rs`, `back/app/chat/message_router/draft/files.rs`, `back/app/chat/message_router/draft/promote.rs`, `back/app/chat/storage_reconciliation.rs` |
| `app.chat` | `core.tls` | `back/app/chat/room_work.rs` |
| `app.chat` | `core.user` | `back/app/chat/history_router.rs`, `back/app/chat/history_router/messages.rs`, `back/app/chat/history_router/panels.rs`, `back/app/chat/history_router/previews.rs`, `back/app/chat/history_router/previews/html.rs`, `back/app/chat/history_router/previews/image.rs`, `back/app/chat/history_router/topics.rs` |
| `app.chat` | `core.websocket` | `back/app/chat/desktop_screen.rs`, `back/app/chat/push_delivery.rs` |
| `app.code` | `app.console` | `back/app/code/checkout.rs`, `back/app/code/editor.rs`, `back/app/code/editor/gateway.rs`, `back/app/code/presentation.rs`, `back/app/code/repositories.rs`, `back/app/code/repositories/store.rs` |
| `app.code` | `app.conversation` | `back/app/code/presentation.rs` |
| `app.code` | `app.harness` | `back/app/code/resources.rs` |
| `app.code` | `app.signals` | `back/app/code/editor/lifecycle.rs` |
| `app.code` | `core.allocation_capacity` | `back/app/code/editor/gateway/socket.rs` |
| `app.code` | `core.dbadmin` | `back/app/code/models.rs` |
| `app.code` | `core.http` | `back/app/code/editor/gateway/http.rs` |
| `app.code` | `core.user` | `back/app/code/editor/controls.rs`, `back/app/code/editor/reservations.rs`, `back/app/code/editor/sessions.rs` |
| `app.code` | `core.websocket` | `back/app/code/editor/sessions.rs` |
| `app.connection` | `app.agent` | `back/app/connection/administration.rs`, `back/app/connection/refresh.rs`, `back/app/connection/runtime/mail.rs` |
| `app.connection` | `app.calendar` | `back/app/connection/calendar_oauth.rs`, `back/app/connection/diagnostics.rs` |
| `app.connection` | `app.console` | `back/app/connection/diagnostics.rs` |
| `app.connection` | `app.contact` | `back/app/connection/diagnostics.rs` |
| `app.connection` | `app.file_share` | `back/app/connection/diagnostics.rs` |
| `app.connection` | `app.llm` | `back/app/connection/refresh/index.rs` |
| `app.connection` | `app.messenger` | `back/app/connection/diagnostics.rs` |
| `app.connection` | `app.services` | `back/app/connection/account_params.rs`, `back/app/connection/calendar_oauth.rs`, `back/app/connection/capabilities.rs`, `back/app/connection/delegated_catalogue.rs`, `back/app/connection/diagnostics.rs`, `back/app/connection/management_read.rs`, `back/app/connection/messenger_account.rs`, `back/app/connection/policy_router.rs`, `back/app/connection/refresh.rs`, `back/app/connection/runtime/protocols.rs` |
| `app.connection` | `bridge.calendar` | `back/app/connection/calendar_oauth.rs` |
| `app.connection` | `bridge.mail` | `back/app/connection/diagnostics.rs` |
| `app.connection` | `core.dbadmin` | `back/app/connection/models.rs`, `back/app/connection/singleton_migration.rs` |
| `app.connection` | `core.decimal_digit` | `back/app/connection/parameters.rs` |
| `app.connection` | `core.events` | `back/app/connection/administration.rs` |
| `app.connection` | `core.http` | `back/app/connection/mcp_oauth/refresh.rs`, `back/app/connection/metadata.rs`, `back/app/connection/mod.rs`, `back/app/connection/oauth/discovery.rs` |
| `app.connection` | `core.outbound_https` | `back/app/connection/mcp_oauth/refresh.rs`, `back/app/connection/oauth/discovery.rs` |
| `app.connection` | `core.params` | `back/app/connection/agent_change.rs`, `back/app/connection/mcp_oauth.rs`, `back/app/connection/messenger_account.rs`, `back/app/connection/mod.rs`, `back/app/connection/parameters.rs`, `back/app/connection/runtime.rs` |
| `app.connection` | `core.settings` | `back/app/connection/diagnostics.rs`, `back/app/connection/mcp_oauth/refresh.rs` |
| `app.connection` | `core.store` | `back/app/connection/administration.rs`, `back/app/connection/agent_change.rs`, `back/app/connection/capabilities.rs`, `back/app/connection/refresh.rs` |
| `app.connection` | `core.tls` | `back/app/connection/mcp_oauth/refresh.rs`, `back/app/connection/metadata.rs` |
| `app.connection` | `core.user` | `back/app/connection/runtime/mail.rs` |
| `app.connection` | `core.websocket` | `back/app/connection/resources.rs` |
| `app.console` | `app.connection` | `back/app/console/accounts.rs`, `back/app/console/bound.rs`, `back/app/console/provision.rs`, `back/app/console/router.rs`, `back/app/console/transport.rs` |
| `app.console` | `app.llm` | `back/app/console/router.rs` |
| `app.console` | `core.dbadmin` | `back/app/console/models.rs` |
| `app.console` | `core.http` | `back/app/console/bound/editor.rs`, `back/app/console/bound/editor/endpoint.rs`, `back/app/console/native.rs`, `back/app/console/router.rs` |
| `app.console` | `core.params` | `back/app/console/bound.rs`, `back/app/console/bound/command.rs`, `back/app/console/files.rs`, `back/app/console/native.rs`, `back/app/console/transport.rs` |
| `app.console` | `core.tls` | `back/app/console/bound/editor.rs` |
| `app.contact` | `app.agent` | `back/app/contact/acquisition.rs`, `back/app/contact/mcp.rs`, `back/app/contact/router.rs` |
| `app.contact` | `app.connection` | `back/app/contact/books.rs`, `back/app/contact/carddav.rs` |
| `app.contact` | `app.conversation` | `back/app/contact/acquisition/source.rs` |
| `app.contact` | `app.harness` | `back/app/contact/acquisition.rs` |
| `app.contact` | `app.memory` | `back/app/contact/edits.rs`, `back/app/contact/forget_http.rs`, `back/app/contact/forgetting.rs`, `back/app/contact/merge.rs` |
| `app.contact` | `app.services` | `back/app/contact/mcp.rs` |
| `app.contact` | `app.work` | `back/app/contact/acquisition/source.rs` |
| `app.contact` | `bridge.calendar` | `back/app/contact/carddav.rs` |
| `app.contact` | `core.dbadmin` | `back/app/contact/models.rs` |
| `app.contact` | `core.editorial` | `back/app/contact/acquisition/detection.rs`, `back/app/contact/edits/projection.rs` |
| `app.contact` | `core.events` | `back/app/contact/forget_http.rs`, `back/app/contact/router.rs` |
| `app.contact` | `core.http` | `back/app/contact/acquisition.rs`, `back/app/contact/edits.rs`, `back/app/contact/mcp.rs`, `back/app/contact/reconciliation.rs`, `back/app/contact/resources.rs` |
| `app.contact` | `core.params` | `back/app/contact/acquisition.rs`, `back/app/contact/acquisition/queue.rs`, `back/app/contact/carddav.rs`, `back/app/contact/coordinates.rs`, `back/app/contact/discovery.rs`, `back/app/contact/mcp.rs`, `back/app/contact/reconciliation.rs` |
| `app.contact` | `core.store` | `back/app/contact/books.rs` |
| `app.contact` | `core.user` | `back/app/contact/forgetting.rs` |
| `app.contact` | `core.websocket` | `back/app/contact/acquisition/queue.rs` |
| `app.conversation` | `app.agent` | `back/app/conversation/activity.rs`, `back/app/conversation/deep_control.rs`, `back/app/conversation/deep_text_admission.rs`, `back/app/conversation/execution.rs`, `back/app/conversation/execution/external_deep.rs`, `back/app/conversation/execution/recovery.rs`, `back/app/conversation/rounds/active.rs`, `back/app/conversation/text_admission.rs`, `back/app/conversation/work_command/admission.rs` |
| `app.conversation` | `app.contact` | `back/app/conversation/text_admission.rs` |
| `app.conversation` | `app.dispatch` | `back/app/conversation/text_admission.rs`, `back/app/conversation/work_command.rs`, `back/app/conversation/work_command/admission.rs`, `back/app/conversation/work_command/preparation.rs` |
| `app.conversation` | `app.document` | `back/app/conversation/process_notifications/outputs.rs` |
| `app.conversation` | `app.dream` | `back/app/conversation/inference/display.rs`, `back/app/conversation/work_command/preparation.rs`, `back/app/conversation/work_command/queue.rs`, `back/app/conversation/work_command/submit.rs` |
| `app.conversation` | `app.file_share` | `back/app/conversation/process_notifications/outputs.rs` |
| `app.conversation` | `app.goal` | `back/app/conversation/external_text_admission.rs` |
| `app.conversation` | `app.harness` | `back/app/conversation/activity.rs`, `back/app/conversation/activity/receipts.rs`, `back/app/conversation/deep_text_admission/canonical_history.rs`, `back/app/conversation/deep_tools.rs`, `back/app/conversation/deep_tools/native.rs`, `back/app/conversation/execution/claude.rs`, `back/app/conversation/execution/claude_history.rs`, `back/app/conversation/execution/claude_queue.rs`, `back/app/conversation/execution/directory.rs`, `back/app/conversation/execution/external_deep.rs`, `back/app/conversation/inference/postgres_tests/pending.rs`, `back/app/conversation/work_command/worker.rs` |
| `app.conversation` | `app.harnesses` | `back/app/conversation/deep_text_admission.rs`, `back/app/conversation/work_command/preparation.rs` |
| `app.conversation` | `app.incident` | `back/app/conversation/execution.rs`, `back/app/conversation/execution/incident.rs`, `back/app/conversation/work_command/worker.rs` |
| `app.conversation` | `app.llm` | `back/app/conversation/activity.rs`, `back/app/conversation/approval_wait.rs`, `back/app/conversation/deep_control.rs`, `back/app/conversation/deep_text_admission.rs`, `back/app/conversation/deep_text_admission/pending_text.rs`, `back/app/conversation/deep_text_admission/pending_text/redirect.rs`, `back/app/conversation/deep_tools/accounting.rs`, `back/app/conversation/execution.rs`, `back/app/conversation/execution/claude.rs`, `back/app/conversation/execution/directory.rs`, `back/app/conversation/execution/external_deep.rs`, `back/app/conversation/execution/external_text.rs`, `back/app/conversation/execution/projection.rs`, `back/app/conversation/resources/observation.rs`, `back/app/conversation/round_control.rs`, `back/app/conversation/rounds.rs`, `back/app/conversation/work_command/admission.rs`, `back/app/conversation/work_command/worker.rs` |
| `app.conversation` | `app.mcp` | `back/app/conversation/activity.rs`, `back/app/conversation/activity/persisted.rs`, `back/app/conversation/deep_tools.rs`, `back/app/conversation/deep_tools/accounting.rs`, `back/app/conversation/deep_tools/native.rs`, `back/app/conversation/execution.rs`, `back/app/conversation/execution/directory.rs`, `back/app/conversation/execution/projection.rs`, `back/app/conversation/work_command/submit.rs` |
| `app.conversation` | `app.memory` | `back/app/conversation/execution/projection.rs` |
| `app.conversation` | `app.messenger` | `back/app/conversation/deep_text_admission.rs`, `back/app/conversation/execution.rs`, `back/app/conversation/execution/external_text/binding.rs`, `back/app/conversation/external_text_admission.rs`, `back/app/conversation/process_notifications.rs`, `back/app/conversation/resources.rs`, `back/app/conversation/work_notifications.rs` |
| `app.conversation` | `app.process` | `back/app/conversation/rounds/active.rs` |
| `app.conversation` | `app.services` | `back/app/conversation/approval_wait/resolve.rs`, `back/app/conversation/approval_wait/service_deleted.rs`, `back/app/conversation/deep_tools/native.rs`, `back/app/conversation/execution/external_deep.rs`, `back/app/conversation/round_control/reissue.rs` |
| `app.conversation` | `app.signals` | `back/app/conversation/deep_tools/native.rs`, `back/app/conversation/execution/claude_queue.rs`, `back/app/conversation/execution/claude_queue/resume.rs`, `back/app/conversation/execution/external_deep.rs`, `back/app/conversation/execution/external_text/delivery.rs`, `back/app/conversation/execution/external_text/queue.rs`, `back/app/conversation/process_notifications.rs`, `back/app/conversation/work_notifications.rs` |
| `app.conversation` | `app.work` | `back/app/conversation/activity.rs`, `back/app/conversation/rounds/sources.rs`, `back/app/conversation/work_command.rs`, `back/app/conversation/work_command/admission.rs`, `back/app/conversation/work_command/preparation.rs`, `back/app/conversation/work_notifications.rs` |
| `app.conversation` | `bridge.mail` | `back/app/conversation/deep_tools/native/remote.rs` |
| `app.conversation` | `bridge.nextcloud` | `back/app/conversation/execution/external_text.rs`, `back/app/conversation/execution/external_text/binding.rs` |
| `app.conversation` | `bridge.openai_messages` | `back/app/conversation/execution/external_deep.rs` |
| `app.conversation` | `bridge.telegram` | `back/app/conversation/execution/external_text/binding.rs`, `back/app/conversation/execution/external_text/queue.rs` |
| `app.conversation` | `core.authorize` | `back/app/conversation/deep_text_admission/pending_text.rs`, `back/app/conversation/deep_text_admission/pending_text/redirect.rs`, `back/app/conversation/inference/native_source.rs`, `back/app/conversation/process_notifications.rs`, `back/app/conversation/round_control/deferred.rs`, `back/app/conversation/work_command/preparation.rs`, `back/app/conversation/work_command/submit.rs`, `back/app/conversation/work_notifications.rs` |
| `app.conversation` | `core.database` | `back/app/conversation/resources.rs` |
| `app.conversation` | `core.dbadmin` | `back/app/conversation/models.rs` |
| `app.conversation` | `core.health` | `back/app/conversation/execution/claude_queue.rs`, `back/app/conversation/execution/external_deep.rs`, `back/app/conversation/execution/external_text/delivery.rs` |
| `app.conversation` | `core.http` | `back/app/conversation/execution/external_text.rs`, `back/app/conversation/execution/external_text/delivery.rs` |
| `app.conversation` | `core.params` | `back/app/conversation/activity.rs`, `back/app/conversation/approval_wait.rs`, `back/app/conversation/deep_checkout.rs`, `back/app/conversation/deep_control.rs`, `back/app/conversation/deep_text_admission.rs`, `back/app/conversation/deep_tools.rs`, `back/app/conversation/execution.rs`, `back/app/conversation/image_input.rs`, `back/app/conversation/inference.rs`, `back/app/conversation/routing.rs`, `back/app/conversation/work_command.rs`, `back/app/conversation/work_command/admission.rs`, `back/app/conversation/work_command/worker.rs` |
| `app.conversation` | `core.settings` | `back/app/conversation/resources.rs` |
| `app.conversation` | `core.storage` | `back/app/conversation/deep_text_admission.rs` |
| `app.conversation` | `core.user` | `back/app/conversation/approval_wait/cancel.rs`, `back/app/conversation/approval_wait/resolve.rs`, `back/app/conversation/external_text_admission.rs` |
| `app.conversation` | `core.websocket` | `back/app/conversation/activity.rs`, `back/app/conversation/deep_control.rs`, `back/app/conversation/deep_text_admission/pending_text.rs`, `back/app/conversation/execution.rs`, `back/app/conversation/execution/external_deep.rs`, `back/app/conversation/work_command.rs` |
| `app.dataset` | `app.document` | `back/app/dataset/router.rs`, `back/app/dataset/router/postgres.rs` |
| `app.dataset` | `app.share` | `back/app/dataset/router.rs` |
| `app.dataset` | `core.tls` | `back/app/dataset/router/postgres.rs`, `back/app/dataset/router/postgres/organization.rs`, `back/app/dataset/router/postgres/sharing.rs`, `back/app/dataset/router/postgres/usages.rs` |
| `app.document` | `app.agent` | `back/app/document/create.rs`, `back/app/document/data_lifecycle/sharing_changes.rs`, `back/app/document/library_facets.rs`, `back/app/document/owner_options.rs`, `back/app/document/ownership.rs`, `back/app/document/ownership/batch.rs`, `back/app/document/references.rs`, `back/app/document/sharing_level.rs`, `back/app/document/source.rs`, `back/app/document/summary.rs` |
| `app.document` | `app.audio` | `back/app/document/attachment_metadata/upload.rs`, `back/app/document/data_lifecycle/organization/icons.rs` |
| `app.document` | `app.browser` | `back/app/document/export_pdf.rs` |
| `app.document` | `app.connection` | `back/app/document/file_search.rs` |
| `app.document` | `app.conversation` | `back/app/document/chat.rs` |
| `app.document` | `app.file_share` | `back/app/document/data_lifecycle/upload.rs`, `back/app/document/deletion.rs`, `back/app/document/file_change.rs`, `back/app/document/file_search.rs`, `back/app/document/import.rs`, `back/app/document/import/archive.rs`, `back/app/document/import/convert.rs`, `back/app/document/text_attachments_test.rs` |
| `app.document` | `app.goal` | `back/app/document/mod.rs` |
| `app.document` | `app.harness` | `back/app/document/attachment_metadata.rs`, `back/app/document/chart.rs`, `back/app/document/data_query.rs`, `back/app/document/mindmap_summary/selections.rs`, `back/app/document/summary_http.rs`, `back/app/document/work_files.rs` |
| `app.document` | `app.image` | `back/app/document/import/convert.rs` |
| `app.document` | `app.memory` | `back/app/document/classification.rs`, `back/app/document/create.rs`, `back/app/document/data_lifecycle.rs`, `back/app/document/deletion.rs`, `back/app/document/file_search.rs`, `back/app/document/mcp_reads.rs`, `back/app/document/mod.rs`, `back/app/document/ownership.rs`, `back/app/document/ownership/batch.rs`, `back/app/document/resource_cleanup.rs`, `back/app/document/sharing_level.rs`, `back/app/document/summary_http.rs`, `back/app/document/text_edit.rs` |
| `app.document` | `app.plugin` | `back/app/document/formats.rs`, `back/app/document/mcp_reads.rs`, `back/app/document/plugin_content.rs`, `back/app/document/text_attachments.rs` |
| `app.document` | `app.process` | `back/app/document/references/process.rs` |
| `app.document` | `app.services` | `back/app/document/mindmap_summary/selections.rs` |
| `app.document` | `app.share` | `back/app/document/manager_projection.rs`, `back/app/document/mcp_reads.rs`, `back/app/document/ownership.rs` |
| `app.document` | `app.signals` | `back/app/document/data_lifecycle/revisions.rs`, `back/app/document/resource_cleanup.rs` |
| `app.document` | `core.allocation_capacity` | `back/app/document/attachment_metadata/upload.rs`, `back/app/document/data_lifecycle/organization/icons.rs`, `back/app/document/data_query/decimal.rs`, `back/app/document/import/convert.rs`, `back/app/document/mcp_reads/pixel_diff.rs`, `back/app/document/plugin_content.rs`, `back/app/document/thumbnail/attachment.rs` |
| `app.document` | `core.authorize` | `back/app/document/file_search.rs`, `back/app/document/mcp_reads.rs`, `back/app/document/references/internal_attachments.rs` |
| `app.document` | `core.dbadmin` | `back/app/document/data_lifecycle/revisions.rs`, `back/app/document/format_migration.rs`, `back/app/document/models.rs`, `back/app/document/privilege_migration.rs` |
| `app.document` | `core.editorial` | `back/app/document/chart.rs`, `back/app/document/data_lifecycle/applications.rs`, `back/app/document/file_change.rs`, `back/app/document/import/convert.rs`, `back/app/document/safety.rs`, `back/app/document/source/diff.rs`, `back/app/document/text_edit/applications.rs`, `back/app/document/work_files/data.rs` |
| `app.document` | `core.events` | `back/app/document/attachment_metadata/changes.rs`, `back/app/document/classification.rs`, `back/app/document/classification/folders.rs`, `back/app/document/classification/nesting.rs`, `back/app/document/create.rs`, `back/app/document/data_lifecycle.rs`, `back/app/document/data_lifecycle/applications.rs`, `back/app/document/data_lifecycle/native_edit.rs`, `back/app/document/deletion.rs`, `back/app/document/import.rs`, `back/app/document/library_keywords.rs`, `back/app/document/ownership.rs`, `back/app/document/thumbnail.rs` |
| `app.document` | `core.http` | `back/app/document/attachment_metadata.rs`, `back/app/document/classification/folders.rs`, `back/app/document/data_lifecycle/revisions.rs`, `back/app/document/file_change.rs`, `back/app/document/goal_tracking.rs`, `back/app/document/library_facets.rs`, `back/app/document/mod.rs`, `back/app/document/source.rs`, `back/app/document/summary.rs`, `back/app/document/text_attachments.rs`, `back/app/document/text_edit/attachments.rs`, `back/app/document/work_files/data.rs` |
| `app.document` | `core.outbound_https` | `back/app/document/attachment_metadata/upload/web.rs` |
| `app.document` | `core.params` | `back/app/document/data_lifecycle/summary.rs` |
| `app.document` | `core.storage` | `back/app/document/attachment_metadata.rs`, `back/app/document/attachment_metadata/changes.rs`, `back/app/document/attachment_metadata/stored.rs`, `back/app/document/attachment_metadata/upload.rs`, `back/app/document/data_lifecycle.rs`, `back/app/document/data_lifecycle/upload.rs`, `back/app/document/file_browser.rs`, `back/app/document/file_change.rs`, `back/app/document/import.rs`, `back/app/document/import/archive.rs`, `back/app/document/resource_cleanup.rs`, `back/app/document/source.rs`, `back/app/document/thumbnail/attachment.rs`, `back/app/document/work_files.rs` |
| `app.document` | `core.tls` | `back/app/document/classification/folder_sharing.rs`, `back/app/document/text_attachments_test.rs` |
| `app.document` | `core.user` | `back/app/document/create.rs`, `back/app/document/data_lifecycle/sharing_changes.rs`, `back/app/document/mcp_reads.rs`, `back/app/document/ownership.rs`, `back/app/document/ownership/batch.rs` |
| `app.document` | `core.websocket` | `back/app/document/file_change.rs`, `back/app/document/goal_tracking.rs`, `back/app/document/mod.rs`, `back/app/document/realtime.rs`, `back/app/document/topic_assignment.rs` |
| `app.documentation` | `core.dbadmin` | `back/app/documentation/models.rs` |
| `app.documentation` | `core.params` | `back/app/documentation/indexing.rs` |
| `app.dream` | `app.agent` | `back/app/dream/live.rs`, `back/app/dream/live/scheduler.rs`, `back/app/dream/manual.rs` |
| `app.dream` | `app.browser` | `back/app/dream/thumbnail/render.rs` |
| `app.dream` | `app.contact` | `back/app/dream/scheduler/publisher/attachments.rs` |
| `app.dream` | `app.conversation` | `back/app/dream/live/scheduler.rs` |
| `app.dream` | `app.document` | `back/app/dream/manual.rs` |
| `app.dream` | `app.file_share` | `back/app/dream/events/queue.rs` |
| `app.dream` | `app.llm` | `back/app/dream/live/scheduler.rs`, `back/app/dream/receipts.rs` |
| `app.dream` | `app.memory` | `back/app/dream/scheduler/process.rs` |
| `app.dream` | `app.signals` | `back/app/dream/events.rs`, `back/app/dream/monitoring.rs` |
| `app.dream` | `app.topic` | `back/app/dream/live.rs` |
| `app.dream` | `bridge.mail` | `back/app/dream/events/queue.rs` |
| `app.dream` | `core.dbadmin` | `back/app/dream/models.rs` |
| `app.dream` | `core.editorial` | `back/app/dream/structure/references.rs` |
| `app.dream` | `core.events` | `back/app/dream/events.rs`, `back/app/dream/events/queue/inspection.rs` |
| `app.dream` | `core.http` | `back/app/dream/events/queue.rs`, `back/app/dream/receipts.rs`, `back/app/dream/structure.rs`, `back/app/dream/structure/references.rs` |
| `app.dream` | `core.params` | `back/app/dream/events/queue.rs` |
| `app.dream` | `core.user` | `back/app/dream/structure.rs` |
| `app.dream` | `core.websocket` | `back/app/dream/events/queue.rs` |
| `app.file_share` | `app.agent` | `back/app/file_share/access.rs`, `back/app/file_share/chat_image.rs`, `back/app/file_share/console_browser.rs`, `back/app/file_share/console_browser/documents.rs`, `back/app/file_share/managed.rs`, `back/app/file_share/managed/directory.rs`, `back/app/file_share/managed/passages.rs`, `back/app/file_share/media.rs`, `back/app/file_share/tools.rs` |
| `app.file_share` | `app.audio` | `back/app/file_share/downloads/thumbnail.rs`, `back/app/file_share/pdf/image.rs`, `back/app/file_share/pdf/office.rs` |
| `app.file_share` | `app.browser` | `back/app/file_share/catalogue_resources/preview/render.rs`, `back/app/file_share/pdf.rs` |
| `app.file_share` | `app.calendar` | `back/app/file_share/console_browser/native/data.rs` |
| `app.file_share` | `app.code` | `back/app/file_share/console_browser/native/data.rs` |
| `app.file_share` | `app.connection` | `back/app/file_share/browser.rs`, `back/app/file_share/connected.rs`, `back/app/file_share/console_browser/mail.rs`, `back/app/file_share/console_browser/reads.rs`, `back/app/file_share/indexing/start.rs`, `back/app/file_share/indexing/traversal.rs`, `back/app/file_share/personal.rs`, `back/app/file_share/plugin_files.rs`, `back/app/file_share/tools.rs` |
| `app.file_share` | `app.console` | `back/app/file_share/catalogue_probe.rs`, `back/app/file_share/console_browser.rs`, `back/app/file_share/console_browser/content.rs`, `back/app/file_share/console_proof.rs`, `back/app/file_share/discovery.rs`, `back/app/file_share/media_console.rs` |
| `app.file_share` | `app.conversation` | `back/app/file_share/directory_receipts.rs` |
| `app.file_share` | `app.document` | `back/app/file_share/console_browser.rs`, `back/app/file_share/console_browser/documents.rs`, `back/app/file_share/downloads.rs`, `back/app/file_share/managed.rs`, `back/app/file_share/managed/passages.rs`, `back/app/file_share/pdf.rs`, `back/app/file_share/tools/change.rs` |
| `app.file_share` | `app.documentation` | `back/app/file_share/media_admission.rs` |
| `app.file_share` | `app.dream` | `back/app/file_share/console_browser.rs`, `back/app/file_share/downloads.rs`, `back/app/file_share/indexing.rs`, `back/app/file_share/uploads.rs` |
| `app.file_share` | `app.goal` | `back/app/file_share/console_browser/native/data.rs`, `back/app/file_share/directory_receipts.rs` |
| `app.file_share` | `app.harness` | `back/app/file_share/directory_search.rs`, `back/app/file_share/downloads.rs`, `back/app/file_share/managed/directory.rs`, `back/app/file_share/managed/passages.rs`, `back/app/file_share/pdf.rs` |
| `app.file_share` | `app.image` | `back/app/file_share/pdf.rs`, `back/app/file_share/pdf/image.rs`, `back/app/file_share/pdf/office.rs`, `back/app/file_share/pdf_insights.rs` |
| `app.file_share` | `app.llm` | `back/app/file_share/discovery.rs`, `back/app/file_share/managed/passages.rs` |
| `app.file_share` | `app.memory` | `back/app/file_share/catalogue_resources/preview.rs`, `back/app/file_share/console_browser/native/data.rs`, `back/app/file_share/downloads.rs` |
| `app.file_share` | `app.messenger` | `back/app/file_share/catalogue_binding.rs`, `back/app/file_share/catalogue_probe.rs`, `back/app/file_share/catalogue_resources/preview.rs`, `back/app/file_share/catalogue_resources/preview/providers.rs`, `back/app/file_share/index_search.rs`, `back/app/file_share/managed.rs` |
| `app.file_share` | `app.plugin` | `back/app/file_share/connected.rs`, `back/app/file_share/discovery.rs` |
| `app.file_share` | `app.process` | `back/app/file_share/directory_receipts.rs`, `back/app/file_share/downloads.rs` |
| `app.file_share` | `app.services` | `back/app/file_share/discovery.rs`, `back/app/file_share/documentation_navigation.rs`, `back/app/file_share/indexing/start.rs`, `back/app/file_share/managed/directory.rs` |
| `app.file_share` | `app.signals` | `back/app/file_share/indexing.rs` |
| `app.file_share` | `app.topic` | `back/app/file_share/console_browser/native/data.rs` |
| `app.file_share` | `app.work` | `back/app/file_share/console_browser/native/data.rs` |
| `app.file_share` | `bridge.affine` | `back/app/file_share/browser/playback.rs`, `back/app/file_share/connected.rs`, `back/app/file_share/connected/operations.rs` |
| `app.file_share` | `bridge.file_locator` | `back/app/file_share/browser.rs`, `back/app/file_share/connected.rs`, `back/app/file_share/connected/operations.rs`, `back/app/file_share/discovery.rs`, `back/app/file_share/personal.rs`, `back/app/file_share/plugin_files.rs`, `back/app/file_share/tools/change.rs` |
| `app.file_share` | `bridge.mail` | `back/app/file_share/catalogue_probe.rs`, `back/app/file_share/catalogue_resources/preview/providers.rs`, `back/app/file_share/connected.rs`, `back/app/file_share/console_browser/mail.rs` |
| `app.file_share` | `bridge.nextcloud` | `back/app/file_share/connected.rs` |
| `app.file_share` | `bridge.samba` | `back/app/file_share/browser.rs`, `back/app/file_share/connected.rs` |
| `app.file_share` | `core.allocation_capacity` | `back/app/file_share/catalogue_resources/preview/cache.rs`, `back/app/file_share/pdf/image.rs` |
| `app.file_share` | `core.authorize` | `back/app/file_share/chat_image.rs`, `back/app/file_share/console_browser/mail.rs`, `back/app/file_share/file_access.rs`, `back/app/file_share/pdf_insights.rs` |
| `app.file_share` | `core.dbadmin` | `back/app/file_share/file_access.rs`, `back/app/file_share/models.rs` |
| `app.file_share` | `core.editorial` | `back/app/file_share/pdf.rs` |
| `app.file_share` | `core.http` | `back/app/file_share/archive_read.rs`, `back/app/file_share/catalogue_resources/preview.rs`, `back/app/file_share/catalogue_resources/preview/render.rs`, `back/app/file_share/chat_image.rs`, `back/app/file_share/console_browser.rs`, `back/app/file_share/console_browser/content.rs`, `back/app/file_share/file_access.rs`, `back/app/file_share/mod.rs`, `back/app/file_share/skill_directory.rs` |
| `app.file_share` | `core.params` | `back/app/file_share/catalogue_probe.rs`, `back/app/file_share/connected.rs`, `back/app/file_share/console_proof.rs`, `back/app/file_share/indexing/start.rs`, `back/app/file_share/indexing/traversal.rs`, `back/app/file_share/media_console.rs`, `back/app/file_share/plugin_files.rs` |
| `app.file_share` | `core.storage` | `back/app/file_share/analysis.rs`, `back/app/file_share/browser.rs`, `back/app/file_share/catalogue_resources/preview/providers.rs`, `back/app/file_share/catalogue_resources/preview/render.rs`, `back/app/file_share/chat_image.rs`, `back/app/file_share/console_browser/chat.rs`, `back/app/file_share/creation.rs`, `back/app/file_share/downloads.rs`, `back/app/file_share/downloads/thumbnail.rs`, `back/app/file_share/file_access.rs`, `back/app/file_share/managed.rs`, `back/app/file_share/pdf.rs`, `back/app/file_share/pdf/image.rs`, `back/app/file_share/personal.rs` |
| `app.file_share` | `core.user` | `back/app/file_share/chat_image.rs`, `back/app/file_share/console_browser/mail.rs`, `back/app/file_share/media.rs`, `back/app/file_share/mod.rs` |
| `app.file_share` | `core.websocket` | `back/app/file_share/indexing/runs.rs`, `back/app/file_share/indexing/start.rs`, `back/app/file_share/observations.rs` |
| `app.goal` | `app.agent` | `back/app/goal/commands.rs`, `back/app/goal/judgement.rs`, `back/app/goal/manual_run/context.rs`, `back/app/goal/mcp.rs`, `back/app/goal/mcp/question/external.rs`, `back/app/goal/retrospective.rs` |
| `app.goal` | `app.contact` | `back/app/goal/referrers.rs` |
| `app.goal` | `app.document` | `back/app/goal/commands.rs`, `back/app/goal/mcp.rs`, `back/app/goal/retrospective.rs` |
| `app.goal` | `app.harness` | `back/app/goal/calendar.rs` |
| `app.goal` | `app.llm` | `back/app/goal/judgement.rs` |
| `app.goal` | `app.memory` | `back/app/goal/calendar.rs`, `back/app/goal/categories.rs`, `back/app/goal/commands.rs`, `back/app/goal/commands/shared.rs`, `back/app/goal/forced_work.rs`, `back/app/goal/judgement.rs`, `back/app/goal/manual_run.rs`, `back/app/goal/mcp/question/wait.rs`, `back/app/goal/mcp/review.rs`, `back/app/goal/retrospective.rs`, `back/app/goal/terminal.rs` |
| `app.goal` | `app.messenger` | `back/app/goal/mcp.rs`, `back/app/goal/mcp/question/external.rs`, `back/app/goal/mcp/question/external/polling.rs`, `back/app/goal/referrers.rs` |
| `app.goal` | `app.process` | `back/app/goal/commands.rs`, `back/app/goal/commands/shared.rs`, `back/app/goal/router.rs` |
| `app.goal` | `app.services` | `back/app/goal/calendar.rs` |
| `app.goal` | `app.signals` | `back/app/goal/manual_run.rs`, `back/app/goal/mcp/question/external.rs`, `back/app/goal/schedule.rs` |
| `app.goal` | `app.skill` | `back/app/goal/mcp/review.rs` |
| `app.goal` | `app.work` | `back/app/goal/cycles.rs`, `back/app/goal/forced_work.rs`, `back/app/goal/manual_run.rs`, `back/app/goal/mcp/review/evidence.rs`, `back/app/goal/memory_source.rs` |
| `app.goal` | `core.authorize` | `back/app/goal/commands/shared.rs`, `back/app/goal/mcp.rs` |
| `app.goal` | `core.dbadmin` | `back/app/goal/models.rs` |
| `app.goal` | `core.editorial` | `back/app/goal/mcp/question.rs`, `back/app/goal/mcp/review.rs` |
| `app.goal` | `core.events` | `back/app/goal/calendar.rs`, `back/app/goal/cycles.rs`, `back/app/goal/manual_run.rs`, `back/app/goal/process.rs`, `back/app/goal/router.rs`, `back/app/goal/terminal.rs` |
| `app.goal` | `core.http` | `back/app/goal/manual_run.rs`, `back/app/goal/mcp.rs`, `back/app/goal/read.rs`, `back/app/goal/referrers.rs`, `back/app/goal/windows.rs` |
| `app.goal` | `core.params` | `back/app/goal/calendar.rs`, `back/app/goal/mcp/question/wait.rs`, `back/app/goal/retrospective.rs`, `back/app/goal/windows.rs` |
| `app.goal` | `core.user` | `back/app/goal/commands.rs`, `back/app/goal/manual_run.rs`, `back/app/goal/mcp.rs`, `back/app/goal/referrers.rs`, `back/app/goal/router.rs` |
| `app.goal` | `core.websocket` | `back/app/goal/calendar.rs`, `back/app/goal/commands.rs`, `back/app/goal/forced_work.rs`, `back/app/goal/manual_run.rs`, `back/app/goal/mcp.rs`, `back/app/goal/mcp/question/external.rs`, `back/app/goal/mcp/question/wait.rs`, `back/app/goal/mcp/review.rs`, `back/app/goal/process.rs`, `back/app/goal/router.rs`, `back/app/goal/windows.rs` |
| `app.harness` | `bridge.claude_agent` | `back/app/harness/mod.rs` |
| `app.harness` | `core.editorial` | `back/app/harness/inference/sanitization/resource_urls.rs` |
| `app.harness` | `core.params` | `back/app/harness/checkpoint.rs` |
| `app.harnesses` | `app.agent` | `back/app/harnesses/router.rs` |
| `app.harnesses` | `app.llm` | `back/app/harnesses/endpoints.rs`, `back/app/harnesses/external.rs` |
| `app.harnesses` | `app.mcp` | `back/app/harnesses/external.rs` |
| `app.harnesses` | `app.work` | `back/app/harnesses/changes.rs`, `back/app/harnesses/router.rs` |
| `app.harnesses` | `bridge.openai_messages` | `back/app/harnesses/external.rs` |
| `app.harnesses` | `core.dbadmin` | `back/app/harnesses/dbadmin.rs`, `back/app/harnesses/models.rs` |
| `app.harnesses` | `core.events` | `back/app/harnesses/changes.rs`, `back/app/harnesses/router.rs`, `back/app/harnesses/router/endpoints.rs` |
| `app.harnesses` | `core.http` | `back/app/harnesses/endpoints.rs` |
| `app.harnesses` | `core.params` | `back/app/harnesses/administration.rs`, `back/app/harnesses/external.rs` |
| `app.harnesses` | `core.store` | `back/app/harnesses/router.rs` |
| `app.image` | `app.agent` | `back/app/image/generation.rs` |
| `app.image` | `app.audio` | `back/app/image/pdf/render.rs` |
| `app.image` | `app.file_share` | `back/app/image/generation/delegated.rs`, `back/app/image/pdf.rs` |
| `app.image` | `app.harness` | `back/app/image/analysis.rs`, `back/app/image/pdf/approval.rs` |
| `app.image` | `app.llm` | `back/app/image/native.rs` |
| `app.image` | `app.services` | `back/app/image/generation/fixture.rs` |
| `app.image` | `app.work` | `back/app/image/generation/delegated.rs` |
| `app.image` | `bridge.fireworks` | `back/app/image/native.rs` |
| `app.image` | `bridge.google` | `back/app/image/native.rs` |
| `app.image` | `bridge.huggingface` | `back/app/image/native.rs` |
| `app.image` | `bridge.mammouth` | `back/app/image/native.rs` |
| `app.image` | `bridge.openai` | `back/app/image/native.rs` |
| `app.image` | `bridge.openrouter` | `back/app/image/native.rs` |
| `app.image` | `core.allocation_capacity` | `back/app/image/native.rs`, `back/app/image/pdf/render.rs` |
| `app.image` | `core.params` | `back/app/image/generation.rs`, `back/app/image/generation/fixture.rs` |
| `app.image` | `core.storage` | `back/app/image/generation/delegated.rs`, `back/app/image/pdf/approval.rs`, `back/app/image/pdf/render.rs` |
| `app.incident` | `app.harness` | `back/app/incident/inspection.rs` |
| `app.incident` | `core.dbadmin` | `back/app/incident/models.rs` |
| `app.incident` | `core.http` | `back/app/incident/router.rs` |
| `app.incident` | `core.params` | `back/app/incident/retention.rs` |
| `app.lab` | `app.agent` | `back/app/lab/datasets/create.rs`, `back/app/lab/datasets/from_work/work_analysis/configuration.rs`, `back/app/lab/datasets/runs/start/configuration.rs`, `back/app/lab/from_message.rs`, `back/app/lab/mcp/topic_range.rs`, `back/app/lab/process_campaign.rs`, `back/app/lab/process_campaign/generate.rs`, `back/app/lab/process_campaign/start.rs`, `back/app/lab/process_campaign/worker.rs`, `back/app/lab/sources.rs` |
| `app.lab` | `app.connection` | `back/app/lab/from_message.rs`, `back/app/lab/mcp/observations/sources.rs`, `back/app/lab/mcp/topic_range.rs` |
| `app.lab` | `app.conversation` | `back/app/lab/mcp/source_import.rs`, `back/app/lab/mcp/source_import/executor.rs` |
| `app.lab` | `app.dispatch` | `back/app/lab/datasets/case_edit.rs`, `back/app/lab/datasets/preview/dispatcher.rs`, `back/app/lab/mcp/source_import/dispatch.rs` |
| `app.lab` | `app.document` | `back/app/lab/mcp/process_dataset.rs`, `back/app/lab/process_campaign.rs`, `back/app/lab/process_campaign/start.rs` |
| `app.lab` | `app.harness` | `back/app/lab/datasets/content.rs`, `back/app/lab/datasets/mcp/comparison.rs`, `back/app/lab/datasets/mcp/summary.rs`, `back/app/lab/datasets/preview.rs`, `back/app/lab/datasets/reviews.rs`, `back/app/lab/from_source.rs`, `back/app/lab/process_campaign/generate/delegated.rs`, `back/app/lab/work.rs`, `back/app/lab/worker/candidate/generation.rs`, `back/app/lab/worker/inference.rs` |
| `app.lab` | `app.llm` | `back/app/lab/datasets/mcp/economics.rs`, `back/app/lab/datasets/runs/rejudge.rs`, `back/app/lab/mcp.rs`, `back/app/lab/mcp/source_import/trace.rs`, `back/app/lab/routes.rs`, `back/app/lab/worker/interactive.rs` |
| `app.lab` | `app.memory` | `back/app/lab/datasets/case_edit/memory.rs`, `back/app/lab/from_source/memory.rs` |
| `app.lab` | `app.messenger` | `back/app/lab/from_source.rs`, `back/app/lab/from_source/memory/conversation.rs` |
| `app.lab` | `app.process` | `back/app/lab/process_campaign.rs`, `back/app/lab/process_campaign/start.rs`, `back/app/lab/process_campaign/worker.rs`, `back/app/lab/worker/interactive/access.rs` |
| `app.lab` | `app.realtime` | `back/app/lab/scheduler.rs` |
| `app.lab` | `app.services` | `back/app/lab/datasets/mcp/summary.rs`, `back/app/lab/mcp/change.rs`, `back/app/lab/mcp/change/generation.rs`, `back/app/lab/mcp/operation.rs` |
| `app.lab` | `app.signals` | `back/app/lab/process_campaign/worker.rs`, `back/app/lab/worker/inference.rs` |
| `app.lab` | `app.skill` | `back/app/lab/datasets/from_work/work_analysis/configuration.rs` |
| `app.lab` | `app.topic` | `back/app/lab/from_source/memory.rs` |
| `app.lab` | `app.voice` | `back/app/lab/mcp/source_import.rs`, `back/app/lab/mcp/source_import/executor.rs` |
| `app.lab` | `app.work` | `back/app/lab/datasets/from_work.rs`, `back/app/lab/datasets/from_work/work_analysis.rs`, `back/app/lab/datasets/preview.rs`, `back/app/lab/from_execution.rs`, `back/app/lab/from_source/memory.rs`, `back/app/lab/mcp/source_import/executor.rs`, `back/app/lab/mcp/source_import/trace.rs` |
| `app.lab` | `core.allocation_capacity` | `back/app/lab/datasets/preview.rs` |
| `app.lab` | `core.authorize` | `back/app/lab/mcp/change.rs`, `back/app/lab/mcp/operation.rs`, `back/app/lab/work/analysis.rs`, `back/app/lab/worker/interactive/access.rs` |
| `app.lab` | `core.dbadmin` | `back/app/lab/models.rs` |
| `app.lab` | `core.editorial` | `back/app/lab/from_source/memory.rs` |
| `app.lab` | `core.events` | `back/app/lab/datasets.rs`, `back/app/lab/datasets/case_edit.rs`, `back/app/lab/datasets/cases.rs`, `back/app/lab/datasets/create.rs`, `back/app/lab/datasets/edit.rs`, `back/app/lab/datasets/restore.rs` |
| `app.lab` | `core.http` | `back/app/lab/datasets.rs`, `back/app/lab/datasets/cases.rs`, `back/app/lab/datasets/mcp/summary.rs`, `back/app/lab/datasets/preview/executor.rs`, `back/app/lab/datasets/runs.rs`, `back/app/lab/datasets/runs/start/cases.rs`, `back/app/lab/datasets/runs/start/configuration.rs`, `back/app/lab/datasets/store.rs`, `back/app/lab/sources.rs`, `back/app/lab/work.rs`, `back/app/lab/worker.rs`, `back/app/lab/worker/candidate.rs`, `back/app/lab/worker/candidate/executor.rs`, `back/app/lab/worker/candidate/generation.rs`, `back/app/lab/worker/inference.rs`, `back/app/lab/worker/judge.rs` |
| `app.lab` | `core.params` | `back/app/lab/datasets/case_edit.rs`, `back/app/lab/datasets/from_work/work_analysis/configuration.rs`, `back/app/lab/datasets/preview.rs`, `back/app/lab/mcp/change.rs`, `back/app/lab/mcp/operation.rs` |
| `app.lab` | `core.tls` | `back/app/lab/worker/candidate/executor/postgres.rs` |
| `app.lab` | `core.user` | `back/app/lab/process_campaign.rs`, `back/app/lab/process_campaign/start.rs`, `back/app/lab/process_campaign/worker.rs`, `back/app/lab/work/analysis.rs`, `back/app/lab/worker/interactive/access.rs` |
| `app.lab` | `core.websocket` | `back/app/lab/datasets/runs/resume.rs`, `back/app/lab/mcp/operation.rs`, `back/app/lab/process_campaign/start.rs`, `back/app/lab/scheduler.rs` |
| `app.llm` | `app.agent` | `back/app/llm/analysis_read.rs`, `back/app/llm/analysis_read/analyze.rs`, `back/app/llm/chat_proxy.rs`, `back/app/llm/chat_proxy/responses.rs`, `back/app/llm/chat_proxy/responses/compact.rs`, `back/app/llm/chat_proxy/stream.rs`, `back/app/llm/chat_speech/message.rs`, `back/app/llm/configured_models.rs`, `back/app/llm/contact.rs`, `back/app/llm/decision_router.rs`, `back/app/llm/document_summary.rs`, `back/app/llm/inference_router.rs`, `back/app/llm/model_admission/personal_audio.rs`, `back/app/llm/model_admission/specialist.rs`, `back/app/llm/model_admission/specialist/avatar.rs`, `back/app/llm/process.rs`, `back/app/llm/profile_selection.rs`, `back/app/llm/provider_pricing.rs`, `back/app/llm/store/journal/decision.rs`, `back/app/llm/worker.rs`, `back/app/llm/worker/tools.rs`, `back/app/llm/worker/tools/process.rs`, `back/app/llm/worker/tools/summary.rs` |
| `app.llm` | `app.browser` | `back/app/llm/worker/tools/probe.rs` |
| `app.llm` | `app.chat` | `back/app/llm/worker/tools/screenshot.rs` |
| `app.llm` | `app.contact` | `back/app/llm/worker/tools/summary.rs` |
| `app.llm` | `app.conversation` | `back/app/llm/embedded_anthropic.rs`, `back/app/llm/embedded_anthropic/gateway.rs`, `back/app/llm/embedded_anthropic/wire.rs`, `back/app/llm/store/journal/codex_retry.rs`, `back/app/llm/store/journal/profile_fallback.rs`, `back/app/llm/store/profile_controls.rs` |
| `app.llm` | `app.dream` | `back/app/llm/decision_execution.rs`, `back/app/llm/store/journal/decision.rs`, `back/app/llm/worker.rs` |
| `app.llm` | `app.file_share` | `back/app/llm/analysis_read.rs` |
| `app.llm` | `app.goal` | `back/app/llm/store.rs` |
| `app.llm` | `app.harness` | `back/app/llm/analysis_read/analyze.rs`, `back/app/llm/analysis_read/analyze/evidence.rs`, `back/app/llm/audio_transport.rs`, `back/app/llm/call_read.rs`, `back/app/llm/call_read/inspection.rs`, `back/app/llm/chat_dictation.rs`, `back/app/llm/chat_proxy.rs`, `back/app/llm/chat_proxy/client_tools.rs`, `back/app/llm/chat_speech.rs`, `back/app/llm/configured_embeddings.rs`, `back/app/llm/decision_execution.rs`, `back/app/llm/decision_router.rs`, `back/app/llm/document_summary.rs`, `back/app/llm/embedded_anthropic/image.rs`, `back/app/llm/embedded_limit.rs`, `back/app/llm/embedded_receipts.rs`, `back/app/llm/embedding.rs`, `back/app/llm/embedding_router.rs`, `back/app/llm/inference_router.rs`, `back/app/llm/model_admission/decision.rs`, `back/app/llm/model_admission/personal_audio.rs`, `back/app/llm/model_admission/specialist.rs`, `back/app/llm/model_admission/specialist/avatar.rs`, `back/app/llm/model_admission/work.rs`, `back/app/llm/process.rs`, `back/app/llm/profile_selection.rs`, `back/app/llm/provider_pricing.rs`, `back/app/llm/provider_resources.rs`, `back/app/llm/rig.rs`, `back/app/llm/rig/generation_capacity.rs`, `back/app/llm/rig/image.rs`, `back/app/llm/rig/partial_usage.rs`, `back/app/llm/rig/retry_history.rs`, `back/app/llm/rig/structured_tools.rs`, `back/app/llm/run_usage.rs`, `back/app/llm/speech_transport.rs`, `back/app/llm/store.rs`, `back/app/llm/store/journal.rs`, `back/app/llm/store/journal/content.rs`, `back/app/llm/store/journal/gateway.rs`, `back/app/llm/store/journal/personal_audio.rs`, `back/app/llm/store/journal/specialist/avatar.rs`, `back/app/llm/store/observation.rs`, `back/app/llm/store/profile_controls.rs`, `back/app/llm/store/stream.rs`, `back/app/llm/worker.rs`, `back/app/llm/worker/chat_journal.rs`, `back/app/llm/worker/tools.rs`, `back/app/llm/worker/tools/recovery.rs` |
| `app.llm` | `app.harnesses` | `back/app/llm/store/managed.rs` |
| `app.llm` | `app.image` | `back/app/llm/analysis_read/analyze/preparation.rs` |
| `app.llm` | `app.incident` | `back/app/llm/store.rs`, `back/app/llm/store/conversation_calls.rs`, `back/app/llm/store/execution.rs`, `back/app/llm/store/journal.rs`, `back/app/llm/store/journal/incident.rs`, `back/app/llm/worker/tools/incident.rs` |
| `app.llm` | `app.lab` | `back/app/llm/decision_execution.rs`, `back/app/llm/store/journal/decision.rs`, `back/app/llm/worker.rs` |
| `app.llm` | `app.mcp` | `back/app/llm/embedded_anthropic/gateway.rs`, `back/app/llm/embedded_anthropic/wire.rs`, `back/app/llm/embedded_anthropic/wire/console.rs`, `back/app/llm/rig/native_tools.rs`, `back/app/llm/run_usage.rs`, `back/app/llm/worker/tools.rs` |
| `app.llm` | `app.memory` | `back/app/llm/decision_execution.rs`, `back/app/llm/decision_router.rs`, `back/app/llm/store/journal/decision.rs`, `back/app/llm/worker.rs` |
| `app.llm` | `app.messenger` | `back/app/llm/analysis_read.rs`, `back/app/llm/store.rs`, `back/app/llm/worker/tools.rs` |
| `app.llm` | `app.plugin` | `back/app/llm/provider_signed.rs` |
| `app.llm` | `app.process` | `back/app/llm/process.rs` |
| `app.llm` | `app.realtime` | `back/app/llm/call_reconciliation.rs` |
| `app.llm` | `app.services` | `back/app/llm/analysis_read/analyze.rs`, `back/app/llm/chat_proxy.rs`, `back/app/llm/store.rs`, `back/app/llm/worker.rs`, `back/app/llm/worker/tools/conversation_approval.rs`, `back/app/llm/worker/tools/desktop.rs`, `back/app/llm/worker/tools/mail.rs` |
| `app.llm` | `app.signals` | `back/app/llm/analysis_read/analyze/preparation.rs`, `back/app/llm/contact.rs`, `back/app/llm/provider_pricing.rs`, `back/app/llm/store/result_wait.rs`, `back/app/llm/store/stream.rs`, `back/app/llm/worker/tools/conversation_approval.rs`, `back/app/llm/worker/tools/screenshot.rs` |
| `app.llm` | `app.skill` | `back/app/llm/worker/tools.rs` |
| `app.llm` | `app.work` | `back/app/llm/embedded_anthropic/gateway.rs`, `back/app/llm/model_admission/decision.rs`, `back/app/llm/store/journal/tools.rs`, `back/app/llm/store/journal/work_recovery.rs`, `back/app/llm/worker/arbitration.rs` |
| `app.llm` | `bridge.anthropic` | `back/app/llm/provider_catalog.rs` |
| `app.llm` | `bridge.azure_speech` | `back/app/llm/provider_catalog.rs`, `back/app/llm/provider_specialized.rs`, `back/app/llm/speech_transport.rs` |
| `app.llm` | `bridge.cerebras` | `back/app/llm/provider_catalog.rs` |
| `app.llm` | `bridge.cohere` | `back/app/llm/provider_catalog.rs`, `back/app/llm/provider_resources.rs` |
| `app.llm` | `bridge.deepseek` | `back/app/llm/provider_catalog.rs`, `back/app/llm/provider_specialized.rs` |
| `app.llm` | `bridge.elevenlabs` | `back/app/llm/audio_transport.rs`, `back/app/llm/chat_speech/message.rs`, `back/app/llm/provider_catalog.rs`, `back/app/llm/provider_specialized.rs`, `back/app/llm/speech_transport.rs` |
| `app.llm` | `bridge.fireworks` | `back/app/llm/model_admission.rs`, `back/app/llm/provider_catalog.rs` |
| `app.llm` | `bridge.google` | `back/app/llm/provider_catalog.rs` |
| `app.llm` | `bridge.groq` | `back/app/llm/provider_catalog.rs` |
| `app.llm` | `bridge.huggingface` | `back/app/llm/audio_transport.rs`, `back/app/llm/embedding.rs`, `back/app/llm/provider_catalog.rs`, `back/app/llm/provider_specialized.rs`, `back/app/llm/speech_transport.rs` |
| `app.llm` | `bridge.mail` | `back/app/llm/worker/tools/mail.rs` |
| `app.llm` | `bridge.mammouth` | `back/app/llm/provider_catalog.rs` |
| `app.llm` | `bridge.mistral` | `back/app/llm/provider_catalog.rs` |
| `app.llm` | `bridge.models_dev` | `back/app/llm/provider_pricing.rs`, `back/app/llm/provider_resources.rs` |
| `app.llm` | `bridge.nvidia` | `back/app/llm/provider_catalog.rs`, `back/app/llm/provider_resources.rs` |
| `app.llm` | `bridge.ollama` | `back/app/llm/rig.rs` |
| `app.llm` | `bridge.openai` | `back/app/llm/model_admission.rs`, `back/app/llm/model_admission/decision.rs`, `back/app/llm/model_admission/work.rs`, `back/app/llm/provider_admin.rs`, `back/app/llm/provider_admin/personal.rs`, `back/app/llm/provider_catalog.rs`, `back/app/llm/provider_pricing.rs`, `back/app/llm/provider_resources.rs`, `back/app/llm/provider_router.rs`, `back/app/llm/provider_specialized.rs`, `back/app/llm/rig.rs` |
| `app.llm` | `bridge.openrouter` | `back/app/llm/provider_catalog.rs`, `back/app/llm/provider_seed.rs` |
| `app.llm` | `bridge.perplexity` | `back/app/llm/model_admission/embedding.rs`, `back/app/llm/provider_catalog.rs`, `back/app/llm/provider_resources.rs` |
| `app.llm` | `bridge.sunoapi` | `back/app/llm/provider_catalog.rs`, `back/app/llm/provider_specialized.rs` |
| `app.llm` | `bridge.systemone` | `back/app/llm/decision_execution.rs`, `back/app/llm/model_admission/decision.rs`, `back/app/llm/provider_resources.rs` |
| `app.llm` | `bridge.together` | `back/app/llm/provider_catalog.rs` |
| `app.llm` | `bridge.xai` | `back/app/llm/provider_catalog.rs`, `back/app/llm/provider_resources.rs`, `back/app/llm/rig.rs`, `back/app/llm/rig/compact_wire.rs` |
| `app.llm` | `core.authorize` | `back/app/llm/analysis_read.rs`, `back/app/llm/budget_router/credit.rs`, `back/app/llm/embedding_router.rs`, `back/app/llm/profile_selection.rs` |
| `app.llm` | `core.dbadmin` | `back/app/llm/mod.rs`, `back/app/llm/models.rs`, `back/app/llm/provider_catalog_index.rs`, `back/app/llm/provider_pricing.rs`, `back/app/llm/provider_seed.rs`, `back/app/llm/video_output_migration.rs` |
| `app.llm` | `core.events` | `back/app/llm/profile_admin/changes.rs`, `back/app/llm/provider_admin.rs` |
| `app.llm` | `core.health` | `back/app/llm/contact.rs`, `back/app/llm/provider_pricing.rs`, `back/app/llm/worker.rs` |
| `app.llm` | `core.http` | `back/app/llm/call_router.rs`, `back/app/llm/chat_proxy.rs`, `back/app/llm/chat_proxy/anthropic.rs`, `back/app/llm/chat_proxy/stream.rs`, `back/app/llm/configured_models.rs`, `back/app/llm/discovery.rs`, `back/app/llm/document_summary.rs`, `back/app/llm/embedded_anthropic/fixture.rs`, `back/app/llm/personal_preferences.rs`, `back/app/llm/profile_admin.rs`, `back/app/llm/profile_admin/changes.rs`, `back/app/llm/provider_admin.rs`, `back/app/llm/provider_pricing.rs`, `back/app/llm/provider_resources.rs`, `back/app/llm/provider_router.rs`, `back/app/llm/provider_router/quota.rs`, `back/app/llm/provider_specialized.rs`, `back/app/llm/store.rs`, `back/app/llm/worker/tools/media.rs` |
| `app.llm` | `core.params` | `back/app/llm/call_read/tools.rs`, `back/app/llm/call_reconciliation.rs`, `back/app/llm/chat_proxy/image.rs`, `back/app/llm/configured_embeddings.rs`, `back/app/llm/contact.rs`, `back/app/llm/decision_execution.rs`, `back/app/llm/embedded_anthropic.rs`, `back/app/llm/embedded_anthropic/fixture.rs`, `back/app/llm/embedded_anthropic/postgres_tests/deep_pause.rs`, `back/app/llm/embedded_anthropic/postgres_tests/deep_pause/ask.rs`, `back/app/llm/embedded_limit.rs`, `back/app/llm/embedding_router.rs`, `back/app/llm/model_admission.rs`, `back/app/llm/model_admission/decision.rs`, `back/app/llm/model_admission/embedding.rs`, `back/app/llm/model_admission/personal_audio.rs`, `back/app/llm/model_admission/specialist.rs`, `back/app/llm/model_admission/specialist/avatar.rs`, `back/app/llm/model_admission/specialist/transcript.rs`, `back/app/llm/profile_selection.rs`, `back/app/llm/store/journal/decision.rs`, `back/app/llm/trace_retention.rs` |
| `app.llm` | `core.storage` | `back/app/llm/analysis_read.rs`, `back/app/llm/analysis_read/analyze/preparation.rs`, `back/app/llm/embedded_anthropic/image.rs`, `back/app/llm/store/files/disk.rs` |
| `app.llm` | `core.store` | `back/app/llm/configured_models.rs`, `back/app/llm/profile_admin/catalogue.rs`, `back/app/llm/profile_admin/changes.rs`, `back/app/llm/profile_selection.rs`, `back/app/llm/provider_admin.rs`, `back/app/llm/provider_admin/personal.rs`, `back/app/llm/provider_router.rs` |
| `app.llm` | `core.team` | `back/app/llm/budget_router.rs`, `back/app/llm/budget_router/credit.rs` |
| `app.llm` | `core.tls` | `back/app/llm/rig.rs` |
| `app.llm` | `core.user` | `back/app/llm/budget_router/credit.rs`, `back/app/llm/call_router/control.rs`, `back/app/llm/model_admission/budget.rs`, `back/app/llm/personal_preferences.rs`, `back/app/llm/provider_admin.rs`, `back/app/llm/provider_admin/personal.rs`, `back/app/llm/provider_router/personal.rs` |
| `app.llm` | `core.websocket` | `back/app/llm/analysis_read/analyze.rs`, `back/app/llm/analysis_read/analyze/preparation.rs`, `back/app/llm/analysis_read/cancel.rs`, `back/app/llm/profile_selection.rs`, `back/app/llm/store.rs`, `back/app/llm/store/approvals.rs`, `back/app/llm/store/result_wait.rs`, `back/app/llm/store/supervision.rs`, `back/app/llm/worker/arbitration.rs` |
| `app.mcp` | `app.agent` | `back/app/mcp/native.rs`, `back/app/mcp/native/audio_message.rs`, `back/app/mcp/native/console/work.rs`, `back/app/mcp/native/receipts.rs`, `back/app/mcp/principal.rs`, `back/app/mcp/system.rs`, `back/app/mcp/tokens.rs`, `back/app/mcp/tools.rs` |
| `app.mcp` | `app.browser` | `back/app/mcp/native/approval.rs`, `back/app/mcp/native/browser.rs`, `back/app/mcp/native/probe.rs` |
| `app.mcp` | `app.calendar` | `back/app/mcp/native.rs`, `back/app/mcp/tools.rs` |
| `app.mcp` | `app.chat` | `back/app/mcp/native.rs`, `back/app/mcp/native/desktop.rs` |
| `app.mcp` | `app.code` | `back/app/mcp/native.rs`, `back/app/mcp/native/repository.rs` |
| `app.mcp` | `app.connection` | `back/app/mcp/native.rs`, `back/app/mcp/native/approval.rs`, `back/app/mcp/native/conversation_approval.rs`, `back/app/mcp/native/trace.rs` |
| `app.mcp` | `app.console` | `back/app/mcp/native.rs`, `back/app/mcp/native/approval.rs`, `back/app/mcp/native/console.rs`, `back/app/mcp/tools.rs` |
| `app.mcp` | `app.conversation` | `back/app/mcp/native.rs`, `back/app/mcp/native/console/work.rs`, `back/app/mcp/native/display.rs`, `back/app/mcp/native/repository.rs` |
| `app.mcp` | `app.document` | `back/app/mcp/file_directory.rs`, `back/app/mcp/native.rs`, `back/app/mcp/native/display.rs`, `back/app/mcp/native/receipts.rs`, `back/app/mcp/tools.rs` |
| `app.mcp` | `app.documentation` | `back/app/mcp/native/sources.rs`, `back/app/mcp/transport.rs` |
| `app.mcp` | `app.file_share` | `back/app/mcp/file_directory.rs`, `back/app/mcp/native.rs`, `back/app/mcp/native/approval.rs`, `back/app/mcp/native/probe.rs`, `back/app/mcp/native/receipts.rs`, `back/app/mcp/native/repository.rs`, `back/app/mcp/native/sources.rs`, `back/app/mcp/tools.rs` |
| `app.mcp` | `app.goal` | `back/app/mcp/native.rs` |
| `app.mcp` | `app.harness` | `back/app/mcp/native/submission.rs`, `back/app/mcp/transport.rs` |
| `app.mcp` | `app.lab` | `back/app/mcp/native.rs`, `back/app/mcp/tools.rs` |
| `app.mcp` | `app.llm` | `back/app/mcp/native.rs`, `back/app/mcp/native/console/work.rs`, `back/app/mcp/native/console/work/dispatch.rs`, `back/app/mcp/native/console/work/journal.rs`, `back/app/mcp/native/delegation.rs`, `back/app/mcp/native/desktop.rs`, `back/app/mcp/tools.rs`, `back/app/mcp/tools/voices.rs` |
| `app.mcp` | `app.memory` | `back/app/mcp/native.rs`, `back/app/mcp/native/receipts.rs`, `back/app/mcp/tools.rs` |
| `app.mcp` | `app.messenger` | `back/app/mcp/native.rs`, `back/app/mcp/native/receipts.rs`, `back/app/mcp/native/recipient.rs` |
| `app.mcp` | `app.multimedia` | `back/app/mcp/native.rs`, `back/app/mcp/native/receipts.rs`, `back/app/mcp/tools.rs`, `back/app/mcp/tools/approval.rs` |
| `app.mcp` | `app.process` | `back/app/mcp/native.rs`, `back/app/mcp/native/receipts.rs`, `back/app/mcp/native/response.rs`, `back/app/mcp/tools.rs` |
| `app.mcp` | `app.services` | `back/app/mcp/arguments.rs`, `back/app/mcp/credentials.rs`, `back/app/mcp/native.rs`, `back/app/mcp/native/approval.rs`, `back/app/mcp/native/audio_message.rs`, `back/app/mcp/native/console/work/decision.rs`, `back/app/mcp/native/conversation_approval.rs`, `back/app/mcp/native/desktop.rs`, `back/app/mcp/principal.rs`, `back/app/mcp/tools.rs`, `back/app/mcp/tools/approval.rs`, `back/app/mcp/tools/inventory.rs`, `back/app/mcp/tools/mail.rs`, `back/app/mcp/transport.rs`, `back/app/mcp/transport/external.rs` |
| `app.mcp` | `app.signals` | `back/app/mcp/native/console/work/dispatch.rs` |
| `app.mcp` | `app.skill` | `back/app/mcp/native.rs`, `back/app/mcp/native/service_skill.rs`, `back/app/mcp/native/skills.rs` |
| `app.mcp` | `app.topic` | `back/app/mcp/native.rs`, `back/app/mcp/native/receipts.rs`, `back/app/mcp/tools.rs` |
| `app.mcp` | `app.voice` | `back/app/mcp/native.rs` |
| `app.mcp` | `app.work` | `back/app/mcp/native.rs`, `back/app/mcp/native/approval.rs`, `back/app/mcp/native/console.rs`, `back/app/mcp/native/console/work.rs`, `back/app/mcp/native/control.rs`, `back/app/mcp/native/delegation.rs`, `back/app/mcp/native/recipient.rs`, `back/app/mcp/native/submission.rs`, `back/app/mcp/tools.rs` |
| `app.mcp` | `bridge.mail` | `back/app/mcp/native.rs`, `back/app/mcp/native/mail.rs`, `back/app/mcp/tools/mail.rs` |
| `app.mcp` | `core.authorize` | `back/app/mcp/native.rs`, `back/app/mcp/native/delivery.rs`, `back/app/mcp/native/recipient.rs` |
| `app.mcp` | `core.dbadmin` | `back/app/mcp/models.rs` |
| `app.mcp` | `core.editorial` | `back/app/mcp/native/trace.rs` |
| `app.mcp` | `core.http` | `back/app/mcp/credentials.rs`, `back/app/mcp/native/audio_message.rs`, `back/app/mcp/native/probe.rs`, `back/app/mcp/principal.rs`, `back/app/mcp/system.rs`, `back/app/mcp/tools/voices.rs`, `back/app/mcp/transport.rs` |
| `app.mcp` | `core.params` | `back/app/mcp/documentation.rs`, `back/app/mcp/native.rs`, `back/app/mcp/native/approval.rs`, `back/app/mcp/system.rs`, `back/app/mcp/transport/external.rs` |
| `app.mcp` | `core.storage` | `back/app/mcp/native.rs`, `back/app/mcp/native/audio_message.rs`, `back/app/mcp/native/delivery.rs` |
| `app.mcp` | `core.user` | `back/app/mcp/native.rs` |
| `app.mcp` | `core.websocket` | `back/app/mcp/native/display.rs` |
| `app.memory` | `app.agent` | `back/app/memory/access.rs`, `back/app/memory/acquisition/extraction.rs`, `back/app/memory/acquisition/worker.rs`, `back/app/memory/deduplication.rs`, `back/app/memory/file_search.rs`, `back/app/memory/indexing.rs`, `back/app/memory/realtime.rs` |
| `app.memory` | `app.contact` | `back/app/memory/browse.rs`, `back/app/memory/file_search.rs`, `back/app/memory/findings/merge.rs`, `back/app/memory/item_router/write.rs`, `back/app/memory/items.rs` |
| `app.memory` | `app.conversation` | `back/app/memory/file_search.rs` |
| `app.memory` | `app.document` | `back/app/memory/acquisition.rs`, `back/app/memory/browse.rs`, `back/app/memory/browse/agenda.rs`, `back/app/memory/browse/semantic.rs`, `back/app/memory/file_search.rs`, `back/app/memory/graph_state.rs`, `back/app/memory/indexing.rs`, `back/app/memory/item_router.rs`, `back/app/memory/item_router/write.rs`, `back/app/memory/items.rs`, `back/app/memory/library_state.rs` |
| `app.memory` | `app.documentation` | `back/app/memory/browse.rs`, `back/app/memory/item_router.rs`, `back/app/memory/item_router/forget.rs`, `back/app/memory/link_router.rs`, `back/app/memory/router.rs` |
| `app.memory` | `app.file_share` | `back/app/memory/browse/semantic.rs`, `back/app/memory/graph_resources.rs`, `back/app/memory/router/indexed.rs` |
| `app.memory` | `app.goal` | `back/app/memory/projection/sources.rs` |
| `app.memory` | `app.llm` | `back/app/memory/acquisition/enqueue.rs`, `back/app/memory/acquisition/extraction.rs`, `back/app/memory/deduplication.rs`, `back/app/memory/file_search.rs`, `back/app/memory/indexing.rs`, `back/app/memory/items.rs`, `back/app/memory/link_reconciliation/topic_maintenance.rs` |
| `app.memory` | `app.messenger` | `back/app/memory/acquisition.rs`, `back/app/memory/acquisition/summary.rs`, `back/app/memory/browse.rs` |
| `app.memory` | `app.process` | `back/app/memory/projection/sources/render.rs` |
| `app.memory` | `app.services` | `back/app/memory/file_search.rs` |
| `app.memory` | `app.signals` | `back/app/memory/acquisition/worker.rs`, `back/app/memory/cleanup_runtime.rs`, `back/app/memory/indexing.rs`, `back/app/memory/projection/sources.rs` |
| `app.memory` | `app.topic` | `back/app/memory/indexing.rs` |
| `app.memory` | `app.work` | `back/app/memory/acquisition.rs`, `back/app/memory/acquisition/enqueue.rs`, `back/app/memory/file_search.rs` |
| `app.memory` | `core.dbadmin` | `back/app/memory/cleanup_journal.rs`, `back/app/memory/models.rs`, `back/app/memory/reference_integrity.rs` |
| `app.memory` | `core.editorial` | `back/app/memory/acquisition/capture.rs`, `back/app/memory/acquisition/consolidation.rs`, `back/app/memory/acquisition/fact.rs`, `back/app/memory/acquisition/summary.rs`, `back/app/memory/catalogue_projection.rs`, `back/app/memory/contact_projection.rs`, `back/app/memory/deduplication.rs`, `back/app/memory/indexing/chunks.rs`, `back/app/memory/item_router/write.rs`, `back/app/memory/media_analysis.rs`, `back/app/memory/projection/sources.rs`, `back/app/memory/projection/sources/render.rs`, `back/app/memory/router/indexed.rs` |
| `app.memory` | `core.events` | `back/app/memory/item_router.rs`, `back/app/memory/item_router/binary.rs`, `back/app/memory/item_router/forget.rs` |
| `app.memory` | `core.http` | `back/app/memory/file_search.rs`, `back/app/memory/findings/merge.rs`, `back/app/memory/findings/resolution.rs`, `back/app/memory/graph_roots/geometry.rs`, `back/app/memory/items.rs`, `back/app/memory/mod.rs` |
| `app.memory` | `core.params` | `back/app/memory/acquisition/enqueue.rs`, `back/app/memory/acquisition/worker.rs`, `back/app/memory/browse/agenda.rs`, `back/app/memory/browse/semantic.rs`, `back/app/memory/browse/upcoming.rs`, `back/app/memory/indexing.rs`, `back/app/memory/items.rs`, `back/app/memory/lab_recall.rs`, `back/app/memory/projection/sources.rs`, `back/app/memory/round_context.rs` |
| `app.memory` | `core.storage` | `back/app/memory/cleanup_runtime.rs`, `back/app/memory/file_search.rs`, `back/app/memory/findings/files.rs`, `back/app/memory/item_router/binary.rs`, `back/app/memory/items.rs`, `back/app/memory/legacy_cleanup.rs`, `back/app/memory/managed_cleanup.rs` |
| `app.memory` | `core.user` | `back/app/memory/realtime.rs` |
| `app.memory` | `core.websocket` | `back/app/memory/cleanup_journal.rs`, `back/app/memory/indexing/documents.rs`, `back/app/memory/indexing/repair.rs`, `back/app/memory/projection.rs` |
| `app.messenger` | `app.agent` | `back/app/messenger/directory.rs`, `back/app/messenger/external_ingress/input.rs`, `back/app/messenger/native_room_list.rs`, `back/app/messenger/process_choices.rs` |
| `app.messenger` | `app.connection` | `back/app/messenger/archived_accounts.rs`, `back/app/messenger/catalogue.rs`, `back/app/messenger/external_ingress.rs`, `back/app/messenger/external_ingress/talk.rs`, `back/app/messenger/external_ingress/whatsapp.rs`, `back/app/messenger/remote.rs` |
| `app.messenger` | `app.contact` | `back/app/messenger/native_input.rs`, `back/app/messenger/native_reply.rs` |
| `app.messenger` | `app.dispatch` | `back/app/messenger/native_input/recovery.rs` |
| `app.messenger` | `app.document` | `back/app/messenger/native_history/delivery/files.rs` |
| `app.messenger` | `app.file_share` | `back/app/messenger/external_ingress/push.rs` |
| `app.messenger` | `app.harness` | `back/app/messenger/clarification.rs`, `back/app/messenger/native_input.rs`, `back/app/messenger/native_reply.rs`, `back/app/messenger/native_resources.rs`, `back/app/messenger/native_room/directory.rs`, `back/app/messenger/process_choices.rs` |
| `app.messenger` | `app.process` | `back/app/messenger/interaction_answer.rs`, `back/app/messenger/process_choices/reminders.rs` |
| `app.messenger` | `app.signals` | `back/app/messenger/listeners.rs`, `back/app/messenger/process_choices/reminders.rs` |
| `app.messenger` | `app.work` | `back/app/messenger/process_choices/reminders.rs` |
| `app.messenger` | `bridge.mail` | `back/app/messenger/diagnostics.rs` |
| `app.messenger` | `bridge.matrix` | `back/app/messenger/remote.rs` |
| `app.messenger` | `bridge.nextcloud` | `back/app/messenger/archived_accounts.rs`, `back/app/messenger/native_history/talk.rs`, `back/app/messenger/remote.rs`, `back/app/messenger/unread.rs` |
| `app.messenger` | `bridge.one_bot` | `back/app/messenger/archived_accounts.rs`, `back/app/messenger/diagnostics.rs`, `back/app/messenger/directory.rs` |
| `app.messenger` | `bridge.telegram` | `back/app/messenger/archived_accounts.rs`, `back/app/messenger/diagnostics.rs` |
| `app.messenger` | `bridge.whatsapp` | `back/app/messenger/archived_accounts.rs` |
| `app.messenger` | `core.authorize` | `back/app/messenger/choices.rs`, `back/app/messenger/native_input/recovery.rs`, `back/app/messenger/native_resources.rs`, `back/app/messenger/process_choices.rs`, `back/app/messenger/process_choices/reminders.rs` |
| `app.messenger` | `core.dbadmin` | `back/app/messenger/contact_rebuild.rs`, `back/app/messenger/models.rs` |
| `app.messenger` | `core.editorial` | `back/app/messenger/native_history/delivery.rs`, `back/app/messenger/native_history/summary.rs`, `back/app/messenger/native_recipients.rs` |
| `app.messenger` | `core.events` | `back/app/messenger/native_preferences.rs` |
| `app.messenger` | `core.http` | `back/app/messenger/archived_accounts.rs`, `back/app/messenger/decisions.rs`, `back/app/messenger/download.rs`, `back/app/messenger/native_history/talk.rs`, `back/app/messenger/requests.rs`, `back/app/messenger/unread.rs` |
| `app.messenger` | `core.params` | `back/app/messenger/archived_accounts.rs`, `back/app/messenger/catalogue.rs`, `back/app/messenger/external_ingress.rs`, `back/app/messenger/mod.rs`, `back/app/messenger/native_input.rs`, `back/app/messenger/native_input/recovery.rs`, `back/app/messenger/setup_status.rs` |
| `app.messenger` | `core.settings` | `back/app/messenger/diagnostics.rs`, `back/app/messenger/listeners.rs`, `back/app/messenger/remote.rs` |
| `app.messenger` | `core.storage` | `back/app/messenger/native_history/delivery/files.rs`, `back/app/messenger/native_input.rs`, `back/app/messenger/native_resources/files.rs` |
| `app.messenger` | `core.user` | `back/app/messenger/external_ingress/input.rs`, `back/app/messenger/native_history.rs`, `back/app/messenger/native_room_list.rs` |
| `app.messenger` | `core.websocket` | `back/app/messenger/decisions.rs`, `back/app/messenger/external_ingress.rs`, `back/app/messenger/mod.rs`, `back/app/messenger/native_history/topics.rs`, `back/app/messenger/native_preferences.rs`, `back/app/messenger/native_read_marker.rs`, `back/app/messenger/native_recipients.rs`, `back/app/messenger/topics.rs` |
| `app.multimedia` | `app.agent` | `back/app/multimedia/store.rs` |
| `app.multimedia` | `app.audio` | `back/app/multimedia/analysis/codec.rs`, `back/app/multimedia/analysis/speech.rs` |
| `app.multimedia` | `app.connection` | `back/app/multimedia/durable_principal/admission.rs` |
| `app.multimedia` | `app.file_share` | `back/app/multimedia/analysis.rs`, `back/app/multimedia/analysis/speech.rs`, `back/app/multimedia/store.rs` |
| `app.multimedia` | `app.harness` | `back/app/multimedia/admission.rs`, `back/app/multimedia/analysis_transport.rs`, `back/app/multimedia/durable_principal.rs`, `back/app/multimedia/store/requests.rs` |
| `app.multimedia` | `app.image` | `back/app/multimedia/analysis.rs`, `back/app/multimedia/analysis/codec.rs` |
| `app.multimedia` | `app.llm` | `back/app/multimedia/admission.rs`, `back/app/multimedia/analysis_transport.rs`, `back/app/multimedia/provider.rs`, `back/app/multimedia/store.rs` |
| `app.multimedia` | `app.mcp` | `back/app/multimedia/durable_principal.rs` |
| `app.multimedia` | `app.services` | `back/app/multimedia/durable_principal/admission.rs`, `back/app/multimedia/permit.rs` |
| `app.multimedia` | `app.signals` | `back/app/multimedia/durable_principal.rs` |
| `app.multimedia` | `app.work` | `back/app/multimedia/admission.rs` |
| `app.multimedia` | `bridge.elevenlabs` | `back/app/multimedia/provider.rs` |
| `app.multimedia` | `bridge.openrouter` | `back/app/multimedia/provider.rs` |
| `app.multimedia` | `bridge.sunoapi` | `back/app/multimedia/provider.rs` |
| `app.multimedia` | `core.authorize` | `back/app/multimedia/analysis/work.rs`, `back/app/multimedia/durable_principal.rs` |
| `app.multimedia` | `core.dbadmin` | `back/app/multimedia/models.rs` |
| `app.multimedia` | `core.http` | `back/app/multimedia/store.rs`, `back/app/multimedia/store/attachment.rs` |
| `app.multimedia` | `core.outbound_https` | `back/app/multimedia/download.rs` |
| `app.multimedia` | `core.params` | `back/app/multimedia/admission.rs`, `back/app/multimedia/durable_principal.rs`, `back/app/multimedia/native_effects.rs`, `back/app/multimedia/permit.rs` |
| `app.multimedia` | `core.storage` | `back/app/multimedia/admission.rs`, `back/app/multimedia/coordinator.rs`, `back/app/multimedia/durable_principal.rs`, `back/app/multimedia/store.rs`, `back/app/multimedia/store/attachment.rs` |
| `app.multimedia` | `core.websocket` | `back/app/multimedia/store.rs` |
| `app.onboarding` | `core.http` | `back/app/onboarding/mod.rs` |
| `app.plugin` | `app.services` | `back/app/plugin/presets.rs` |
| `app.plugin` | `core.allocation_capacity` | `back/app/plugin/archive.rs` |
| `app.plugin` | `core.dbadmin` | `back/app/plugin/models.rs` |
| `app.plugin` | `core.events` | `back/app/plugin/registry.rs`, `back/app/plugin/router.rs` |
| `app.plugin` | `core.http` | `back/app/plugin/mod.rs`, `back/app/plugin/router.rs`, `back/app/plugin/samples.rs` |
| `app.plugin` | `core.settings` | `back/app/plugin/catalogue/mirror.rs` |
| `app.process` | `app.agent` | `back/app/process/catalogue.rs`, `back/app/process/decisions.rs`, `back/app/process/definition_owner.rs`, `back/app/process/external_admission.rs`, `back/app/process/external_admission/external_resources.rs`, `back/app/process/external_definitions.rs`, `back/app/process/external_dispatch.rs`, `back/app/process/external_dispatch/files.rs`, `back/app/process/external_edits.rs`, `back/app/process/mcp/activity.rs`, `back/app/process/mcp/change.rs`, `back/app/process/mcp/change/analysis.rs`, `back/app/process/mcp/change/controls.rs`, `back/app/process/mcp/change/definitions.rs`, `back/app/process/mcp/change/start.rs`, `back/app/process/native_launch/access.rs`, `back/app/process/operations.rs`, `back/app/process/people.rs`, `back/app/process/rest_activities/dispatch.rs`, `back/app/process/rest_activities/scheduled.rs`, `back/app/process/rest_start.rs`, `back/app/process/run_access.rs`, `back/app/process/run_download.rs`, `back/app/process/run_inputs.rs`, `back/app/process/run_router/list.rs`, `back/app/process/scheduled_admission.rs`, `back/app/process/scheduled_worker.rs`, `back/app/process/scheduled_worker/broker.rs`, `back/app/process/sharing_router/options.rs` |
| `app.process` | `app.calendar` | `back/app/process/external_dispatch.rs` |
| `app.process` | `app.conversation` | `back/app/process/mcp/preparation.rs`, `back/app/process/mcp/preparation/persistence.rs` |
| `app.process` | `app.document` | `back/app/process/definition_history.rs`, `back/app/process/external_admission/external_inputs.rs`, `back/app/process/mcp/preparation/persistence.rs`, `back/app/process/resources/provenance.rs`, `back/app/process/run_inputs.rs`, `back/app/process/run_inputs/apply.rs`, `back/app/process/run_inputs/upload.rs` |
| `app.process` | `app.file_share` | `back/app/process/external_admission/external_resources.rs`, `back/app/process/mcp/preparation.rs`, `back/app/process/resources/attachments.rs`, `back/app/process/run_download.rs`, `back/app/process/run_inputs.rs`, `back/app/process/variable_content.rs` |
| `app.process` | `app.goal` | `back/app/process/external_dispatch.rs` |
| `app.process` | `app.harness` | `back/app/process/resources/attachments.rs`, `back/app/process/resources/runs.rs`, `back/app/process/rest_start.rs`, `back/app/process/run_inputs/apply.rs`, `back/app/process/run_router/catalogue.rs`, `back/app/process/scheduled_worker/broker.rs` |
| `app.process` | `app.llm` | `back/app/process/decisions.rs`, `back/app/process/execution_plan.rs`, `back/app/process/run_router.rs`, `back/app/process/scheduled_control.rs`, `back/app/process/scheduled_run_router.rs` |
| `app.process` | `app.mcp` | `back/app/process/scheduled_worker/broker.rs` |
| `app.process` | `app.messenger` | `back/app/process/human_requests.rs`, `back/app/process/mcp/activity/question.rs`, `back/app/process/mcp/pending.rs`, `back/app/process/mcp/reply.rs` |
| `app.process` | `app.services` | `back/app/process/bpmn_legacy_activities.rs`, `back/app/process/children.rs`, `back/app/process/definition_write.rs`, `back/app/process/engine_services.rs`, `back/app/process/external_callback/receipt.rs`, `back/app/process/external_edits.rs`, `back/app/process/internal_metrics.rs`, `back/app/process/internal_nodes.rs`, `back/app/process/mcp.rs`, `back/app/process/mcp/activity.rs`, `back/app/process/mcp/change.rs`, `back/app/process/mcp/change/definitions.rs`, `back/app/process/mcp/change/discovery.rs`, `back/app/process/mcp/change/start.rs`, `back/app/process/mod.rs`, `back/app/process/references.rs`, `back/app/process/resource_options/preview.rs`, `back/app/process/resources/attachments.rs`, `back/app/process/rest_activities.rs`, `back/app/process/rest_start.rs`, `back/app/process/run_access.rs`, `back/app/process/scheduled_run_router.rs`, `back/app/process/scheduled_worker/broker.rs` |
| `app.process` | `app.share` | `back/app/process/definition_owner.rs`, `back/app/process/sharing_router.rs`, `back/app/process/sharing_router/options.rs` |
| `app.process` | `app.signals` | `back/app/process/external_worker.rs`, `back/app/process/external_worker/monitor.rs`, `back/app/process/human_requests.rs`, `back/app/process/message_flows.rs`, `back/app/process/rest_activities.rs`, `back/app/process/scheduled_worker/schedule.rs`, `back/app/process/signal_deliveries.rs`, `back/app/process/signal_starts.rs` |
| `app.process` | `app.work` | `back/app/process/external_admission.rs`, `back/app/process/external_callback.rs`, `back/app/process/external_dispatch.rs`, `back/app/process/mcp/activity/question.rs`, `back/app/process/mcp/reply.rs`, `back/app/process/run_router/room.rs`, `back/app/process/scheduled_control.rs`, `back/app/process/scheduled_run_router/operational.rs`, `back/app/process/scheduled_worker/activities.rs`, `back/app/process/scheduled_worker/broker.rs` |
| `app.process` | `bridge.n8n` | `back/app/process/engine_services.rs`, `back/app/process/external_admission.rs`, `back/app/process/external_admission/external_inputs.rs`, `back/app/process/external_cancel.rs`, `back/app/process/external_dispatch.rs`, `back/app/process/external_dispatch/files.rs`, `back/app/process/external_refresh.rs`, `back/app/process/external_sync.rs`, `back/app/process/external_worker/monitor.rs`, `back/app/process/mcp/change/discovery.rs` |
| `app.process` | `core.authorize` | `back/app/process/collaborations/edit.rs`, `back/app/process/mcp/activity.rs`, `back/app/process/resources/attachments.rs` |
| `app.process` | `core.dbadmin` | `back/app/process/document_format_migration.rs`, `back/app/process/models.rs` |
| `app.process` | `core.editorial` | `back/app/process/execution_plan.rs`, `back/app/process/memory_output.rs`, `back/app/process/resources.rs` |
| `app.process` | `core.events` | `back/app/process/collaborations/edit.rs`, `back/app/process/definition_detail.rs`, `back/app/process/definition_owner.rs`, `back/app/process/external_edits.rs`, `back/app/process/run_delete.rs` |
| `app.process` | `core.health` | `back/app/process/external_worker.rs` |
| `app.process` | `core.http` | `back/app/process/collaborations/conversation.rs`, `back/app/process/collaborations/flows.rs`, `back/app/process/collaborations/schema.rs`, `back/app/process/external_admission/external_inputs.rs`, `back/app/process/external_callback/receipt.rs`, `back/app/process/external_dispatch/files.rs`, `back/app/process/mcp.rs`, `back/app/process/mod.rs`, `back/app/process/run_router/list.rs` |
| `app.process` | `core.outbound_https` | `back/app/process/python_runner.rs` |
| `app.process` | `core.params` | `back/app/process/definition_history.rs`, `back/app/process/export.rs`, `back/app/process/mcp/change.rs`, `back/app/process/mcp/change/discovery.rs`, `back/app/process/mcp/change/retry.rs`, `back/app/process/mcp/change/start.rs`, `back/app/process/metrics.rs`, `back/app/process/retention.rs`, `back/app/process/run_delete.rs`, `back/app/process/run_router/catalogue.rs`, `back/app/process/scheduled_worker.rs`, `back/app/process/scheduled_worker/broker.rs`, `back/app/process/scheduled_worker/python.rs` |
| `app.process` | `core.storage` | `back/app/process/external_dispatch/files.rs`, `back/app/process/mcp/change/delete.rs`, `back/app/process/resources/attachments.rs`, `back/app/process/resources/provenance.rs`, `back/app/process/run_inputs.rs`, `back/app/process/run_inputs/upload.rs` |
| `app.process` | `core.tls` | `back/app/process/definition_history.rs`, `back/app/process/export.rs`, `back/app/process/metrics.rs`, `back/app/process/people.rs`, `back/app/process/python_runner.rs`, `back/app/process/retention.rs`, `back/app/process/run_delete.rs` |
| `app.process` | `core.user` | `back/app/process/definition_owner.rs`, `back/app/process/external_admission/external_resources.rs`, `back/app/process/human_requests/delivery.rs`, `back/app/process/mod.rs`, `back/app/process/people.rs`, `back/app/process/scheduled_worker/imports.rs`, `back/app/process/signal_starts.rs` |
| `app.process` | `core.websocket` | `back/app/process/mcp/change/signal.rs`, `back/app/process/rest_activities.rs`, `back/app/process/rest_activities/scheduled.rs`, `back/app/process/run_events.rs`, `back/app/process/scheduled_control.rs` |
| `app.project` | `app.agent` | `back/app/project/write.rs` |
| `app.project` | `app.dream` | `back/app/project/mod.rs` |
| `app.project` | `app.file_share` | `back/app/project/access_events.rs`, `back/app/project/attachments.rs` |
| `app.project` | `app.harness` | `back/app/project/mcp.rs`, `back/app/project/resources.rs` |
| `app.project` | `app.services` | `back/app/project/attachments.rs`, `back/app/project/mcp.rs`, `back/app/project/mod.rs` |
| `app.project` | `core.dbadmin` | `back/app/project/access_events.rs`, `back/app/project/dbadmin.rs`, `back/app/project/models.rs` |
| `app.project` | `core.editorial` | `back/app/project/write.rs` |
| `app.project` | `core.params` | `back/app/project/mod.rs` |
| `app.project` | `core.user` | `back/app/project/mod.rs`, `back/app/project/read.rs`, `back/app/project/resources.rs`, `back/app/project/router.rs`, `back/app/project/write.rs` |
| `app.realtime` | `app.llm` | `back/app/realtime/llm_call.rs` |
| `app.realtime` | `core.websocket` | `back/app/realtime.rs` |
| `app.services` | `app.agent` | `back/app/services/agent_admin_request.rs`, `back/app/services/inventory_router/permissions.rs`, `back/app/services/mcp_preview/candidates.rs`, `back/app/services/native_capabilities.rs`, `back/app/services/runtime_authorizations/journal_request.rs`, `back/app/services/service_change.rs`, `back/app/services/service_reads.rs`, `back/app/services/team_directory/approval.rs`, `back/app/services/team_directory/approval/inspection.rs`, `back/app/services/team_directory/approval/principal.rs`, `back/app/services/team_directory/receipts.rs` |
| `app.services` | `app.browser` | `back/app/services/team_directory/approval.rs`, `back/app/services/team_directory/approval/dispatch.rs` |
| `app.services` | `app.calendar` | `back/app/services/service_change.rs` |
| `app.services` | `app.chat` | `back/app/services/desktop_mcp/socket.rs` |
| `app.services` | `app.connection` | `back/app/services/administration.rs`, `back/app/services/administration/deletion.rs`, `back/app/services/assistant_installation.rs`, `back/app/services/authorization_read.rs`, `back/app/services/calendar.rs`, `back/app/services/definition_update.rs`, `back/app/services/delegated_definition.rs`, `back/app/services/desktop_mcp/register.rs`, `back/app/services/external_mcp.rs`, `back/app/services/external_mcp/deep.rs`, `back/app/services/external_mcp/http.rs`, `back/app/services/global_policy.rs`, `back/app/services/inventory_router.rs`, `back/app/services/inventory_router/agent_tools.rs`, `back/app/services/inventory_router/permissions.rs`, `back/app/services/legacy_service_administration.rs`, `back/app/services/management_read.rs`, `back/app/services/mandatory.rs`, `back/app/services/mcp_preview/candidates.rs`, `back/app/services/mod.rs`, `back/app/services/native_capabilities/calendar.rs`, `back/app/services/native_capabilities/mail.rs`, `back/app/services/parameter_schema.rs`, `back/app/services/rest.rs`, `back/app/services/service_change/generation.rs`, `back/app/services/team_directory.rs`, `back/app/services/team_directory/approval/dispatch.rs`, `back/app/services/team_directory/approval/remember.rs` |
| `app.services` | `app.console` | `back/app/services/management_read.rs`, `back/app/services/native_capabilities/console.rs`, `back/app/services/team_directory/approval.rs`, `back/app/services/team_directory/approval/dispatch.rs` |
| `app.services` | `app.conversation` | `back/app/services/authorization_read.rs`, `back/app/services/runtime_grants.rs`, `back/app/services/team_directory/approval.rs`, `back/app/services/team_directory/approval/dispatch.rs`, `back/app/services/team_directory/approval/inspection.rs` |
| `app.services` | `app.dispatch` | `back/app/services/inventory_router/agent_tools.rs` |
| `app.services` | `app.document` | `back/app/services/service_change.rs`, `back/app/services/team_directory/approval.rs` |
| `app.services` | `app.file_share` | `back/app/services/discovery.rs`, `back/app/services/service_change.rs`, `back/app/services/team_directory/approval.rs`, `back/app/services/team_directory/approval/dispatch.rs` |
| `app.services` | `app.goal` | `back/app/services/service_change.rs` |
| `app.services` | `app.harness` | `back/app/services/authorization_read_router.rs`, `back/app/services/delegated_definition.rs`, `back/app/services/native_capabilities/console.rs`, `back/app/services/service_detail.rs`, `back/app/services/team_directory/approval.rs`, `back/app/services/team_directory/members.rs` |
| `app.services` | `app.harnesses` | `back/app/services/inventory_router.rs`, `back/app/services/runtime_grants.rs` |
| `app.services` | `app.image` | `back/app/services/service_change.rs`, `back/app/services/team_directory/approval.rs`, `back/app/services/team_directory/approval/dispatch.rs`, `back/app/services/team_directory/approval/dispatch/pdf.rs` |
| `app.services` | `app.incident` | `back/app/services/team_directory/approval/inspection.rs` |
| `app.services` | `app.lab` | `back/app/services/service_change.rs`, `back/app/services/team_directory/approval/dispatch.rs` |
| `app.services` | `app.llm` | `back/app/services/authorization_read.rs`, `back/app/services/service_change.rs`, `back/app/services/team_directory/approval/dispatch.rs`, `back/app/services/team_directory/approval/inspection.rs` |
| `app.services` | `app.mcp` | `back/app/services/authorization_read.rs`, `back/app/services/external_mcp/approval.rs`, `back/app/services/service_change.rs`, `back/app/services/team_directory.rs`, `back/app/services/team_directory/approval.rs`, `back/app/services/team_directory/approval/dispatch/audio_message.rs`, `back/app/services/team_directory/approval/principal.rs` |
| `app.services` | `app.memory` | `back/app/services/definition_update.rs` |
| `app.services` | `app.messenger` | `back/app/services/administration/catalogue.rs`, `back/app/services/authorization_read/journal.rs`, `back/app/services/authorization_read/reconciliation.rs`, `back/app/services/authorization_read_router.rs`, `back/app/services/definition_update.rs`, `back/app/services/inventory_router/agent_tools.rs`, `back/app/services/inventory_router/permissions.rs`, `back/app/services/native_capabilities/catalogue.rs`, `back/app/services/team_directory/approval.rs` |
| `app.services` | `app.multimedia` | `back/app/services/inventory_router/visibility.rs`, `back/app/services/native_capabilities.rs`, `back/app/services/service_change.rs`, `back/app/services/service_change/generation.rs`, `back/app/services/team_directory/approval/inspection.rs` |
| `app.services` | `app.plugin` | `back/app/services/administration/catalogue.rs` |
| `app.services` | `app.process` | `back/app/services/service_change.rs`, `back/app/services/team_directory/approval/dispatch.rs` |
| `app.services` | `app.signals` | `back/app/services/authorization_read/notifications.rs`, `back/app/services/desktop_mcp/queue.rs`, `back/app/services/desktop_mcp/socket.rs` |
| `app.services` | `app.skill` | `back/app/services/service_change.rs`, `back/app/services/team_directory/approval/dispatch.rs` |
| `app.services` | `app.topic` | `back/app/services/service_change.rs` |
| `app.services` | `app.voice` | `back/app/services/team_directory/approval/inspection.rs` |
| `app.services` | `app.work` | `back/app/services/authorization_read.rs`, `back/app/services/authorization_read/notifications.rs`, `back/app/services/runtime_grants.rs`, `back/app/services/team_directory/approval.rs` |
| `app.services` | `bridge.mail` | `back/app/services/team_directory/approval.rs`, `back/app/services/team_directory/approval/dispatch.rs`, `back/app/services/team_directory/approval/principal.rs` |
| `app.services` | `core.allocation_capacity` | `back/app/services/catalog_icon.rs`, `back/app/services/desktop_mcp/socket.rs` |
| `app.services` | `core.authorize` | `back/app/services/authorization_views.rs`, `back/app/services/external_mcp/approval.rs`, `back/app/services/inventory_router/visibility.rs`, `back/app/services/native_capabilities.rs`, `back/app/services/native_capabilities/catalogue.rs` |
| `app.services` | `core.database` | `back/app/services/authorization_views.rs`, `back/app/services/team_directory.rs` |
| `app.services` | `core.dbadmin` | `back/app/services/assistant_installation.rs`, `back/app/services/builtin_calendar.rs`, `back/app/services/builtin_console.rs`, `back/app/services/builtin_documentation.rs`, `back/app/services/conversation_policy_migration.rs`, `back/app/services/legacy_service_administration.rs`, `back/app/services/legacy_service_families.rs`, `back/app/services/legacy_service_migration.rs`, `back/app/services/legacy_service_names.rs`, `back/app/services/legacy_work_policies.rs`, `back/app/services/mandatory.rs`, `back/app/services/mod.rs`, `back/app/services/models.rs`, `back/app/services/naming_migration.rs`, `back/app/services/service_catalogue.rs` |
| `app.services` | `core.editorial` | `back/app/services/team_directory.rs` |
| `app.services` | `core.events` | `back/app/services/administration.rs`, `back/app/services/administration/deletion.rs`, `back/app/services/administration/exchange.rs` |
| `app.services` | `core.http` | `back/app/services/desktop_mcp/mod.rs`, `back/app/services/external_mcp/catalogue.rs`, `back/app/services/external_mcp/chat.rs`, `back/app/services/external_mcp/http/preview.rs`, `back/app/services/inventory_router/agent_tools.rs`, `back/app/services/mod.rs`, `back/app/services/team_directory/approval/dispatch.rs`, `back/app/services/team_directory/approval/dispatch/audio_message.rs` |
| `app.services` | `core.params` | `back/app/services/authorization_read_router/coexist/decision.rs`, `back/app/services/calendar.rs`, `back/app/services/deferred.rs`, `back/app/services/definition_update.rs`, `back/app/services/delegated_definition.rs`, `back/app/services/desktop_mcp/queue.rs`, `back/app/services/external_mcp.rs`, `back/app/services/global_policy.rs`, `back/app/services/inventory_router/visibility.rs`, `back/app/services/mcp_preview/candidates.rs`, `back/app/services/native_capabilities/search.rs`, `back/app/services/rest.rs`, `back/app/services/runtime_grants.rs`, `back/app/services/service_detail.rs`, `back/app/services/service_reads.rs`, `back/app/services/team_directory/approval/configuration.rs` |
| `app.services` | `core.settings` | `back/app/services/authorization_views.rs`, `back/app/services/external_mcp/http.rs`, `back/app/services/external_mcp/http/preview.rs`, `back/app/services/mcp_preview/mod.rs`, `back/app/services/team_directory.rs` |
| `app.services` | `core.storage` | `back/app/services/administration/deletion.rs`, `back/app/services/native_capabilities.rs`, `back/app/services/service_change.rs`, `back/app/services/team_directory/approval/dispatch/pdf.rs` |
| `app.services` | `core.store` | `back/app/services/administration.rs`, `back/app/services/delegated_definition.rs`, `back/app/services/desktop_mcp/register.rs`, `back/app/services/global_policy.rs`, `back/app/services/inventory_router/conversation.rs`, `back/app/services/management_read/references.rs`, `back/app/services/team_directory/approval/dispatch.rs`, `back/app/services/tools.rs` |
| `app.services` | `core.team` | `back/app/services/team_directory/receipts.rs` |
| `app.services` | `core.tls` | `back/app/services/external_mcp/http.rs`, `back/app/services/mcp_preview/network.rs`, `back/app/services/rest/request.rs` |
| `app.services` | `core.user` | `back/app/services/authorization_views.rs`, `back/app/services/desktop_mcp/socket.rs`, `back/app/services/external_mcp/approval.rs`, `back/app/services/native_capabilities/search.rs`, `back/app/services/team_directory/approval.rs`, `back/app/services/team_directory/approval/answer.rs`, `back/app/services/team_directory/approval/inactive.rs` |
| `app.services` | `core.websocket` | `back/app/services/authorization_read/notifications.rs`, `back/app/services/desktop_mcp/queue.rs` |
| `app.share` | `core.dbadmin` | `back/app/share/cache.rs`, `back/app/share/models.rs` |
| `app.signals` | `app.dream` | `back/app/signals.rs` |
| `app.signals` | `app.memory` | `back/app/signals.rs` |
| `app.signals` | `app.realtime` | `back/app/signals.rs` |
| `app.signals` | `core.events` | `back/app/signals.rs` |
| `app.signals` | `core.http` | `back/app/signals.rs` |
| `app.signals` | `core.store` | `back/app/signals.rs` |
| `app.signals` | `core.websocket` | `back/app/signals.rs` |
| `app.skill` | `app.agent` | `back/app/skill/change.rs`, `back/app/skill/files.rs`, `back/app/skill/mcp/administration.rs`, `back/app/skill/ownership.rs`, `back/app/skill/router/generation.rs`, `back/app/skill/router/policy.rs`, `back/app/skill/service.rs` |
| `app.skill` | `app.connection` | `back/app/skill/migration.rs` |
| `app.skill` | `app.services` | `back/app/skill/files.rs`, `back/app/skill/router/generation.rs` |
| `app.skill` | `app.work` | `back/app/skill/router/generation.rs` |
| `app.skill` | `core.authorize` | `back/app/skill/change.rs`, `back/app/skill/mcp/administration.rs` |
| `app.skill` | `core.buffers` | `back/app/skill/archives.rs`, `back/app/skill/router.rs` |
| `app.skill` | `core.dbadmin` | `back/app/skill/migration.rs`, `back/app/skill/models.rs`, `back/app/skill/seed.rs` |
| `app.skill` | `core.editorial` | `back/app/skill/learning.rs` |
| `app.skill` | `core.events` | `back/app/skill/router/policy.rs` |
| `app.skill` | `core.http` | `back/app/skill/files.rs`, `back/app/skill/router.rs` |
| `app.skill` | `core.params` | `back/app/skill/personal.rs` |
| `app.skill` | `core.store` | `back/app/skill/change.rs`, `back/app/skill/change/files.rs`, `back/app/skill/files/generated.rs`, `back/app/skill/learning.rs`, `back/app/skill/service.rs` |
| `app.topic` | `app.conversation` | `back/app/topic/change.rs`, `back/app/topic/edit.rs` |
| `app.topic` | `app.document` | `back/app/topic/catalogue.rs`, `back/app/topic/router/assignment.rs` |
| `app.topic` | `app.harness` | `back/app/topic/resources.rs` |
| `app.topic` | `app.memory` | `back/app/topic/change.rs` |
| `app.topic` | `app.messenger` | `back/app/topic/change.rs`, `back/app/topic/edit.rs` |
| `app.topic` | `app.work` | `back/app/topic/change.rs`, `back/app/topic/edit.rs` |
| `app.topic` | `core.authorize` | `back/app/topic/tools.rs` |
| `app.topic` | `core.dbadmin` | `back/app/topic/models.rs` |
| `app.topic` | `core.editorial` | `back/app/topic/edit.rs` |
| `app.topic` | `core.events` | `back/app/topic/router.rs` |
| `app.voice` | `app.agent` | `back/app/voice/browser.rs`, `back/app/voice/browser/profile.rs` |
| `app.voice` | `app.chat` | `back/app/voice/listeners/talk.rs` |
| `app.voice` | `app.harness` | `back/app/voice/browser.rs`, `back/app/voice/history/export.rs` |
| `app.voice` | `app.llm` | `back/app/voice/browser/profile.rs`, `back/app/voice/history.rs`, `back/app/voice/history/read.rs`, `back/app/voice/ownership.rs` |
| `app.voice` | `app.messenger` | `back/app/voice/listeners/talk/ocs.rs`, `back/app/voice/listeners/talk/ocs/transport.rs` |
| `app.voice` | `app.signals` | `back/app/voice/deletion.rs`, `back/app/voice/listeners.rs` |
| `app.voice` | `app.topic` | `back/app/voice/history/topic_assignment.rs` |
| `app.voice` | `bridge.matrix` | `back/app/voice/listeners.rs`, `back/app/voice/listeners/outgoing.rs` |
| `app.voice` | `bridge.nextcloud` | `back/app/voice/listeners/talk/ocs.rs` |
| `app.voice` | `bridge.openai` | `back/app/voice/browser/profile.rs` |
| `app.voice` | `core.allocation_capacity` | `back/app/voice/listeners/talk/hpb.rs` |
| `app.voice` | `core.dbadmin` | `back/app/voice/legacy_service_migration.rs`, `back/app/voice/models.rs` |
| `app.voice` | `core.events` | `back/app/voice/browser.rs`, `back/app/voice/listeners/session.rs` |
| `app.voice` | `core.health` | `back/app/voice/ownership.rs` |
| `app.voice` | `core.http` | `back/app/voice/history/export.rs`, `back/app/voice/listeners.rs`, `back/app/voice/listeners/talk/ocs/transport.rs` |
| `app.voice` | `core.params` | `back/app/voice/browser.rs`, `back/app/voice/listeners/talk.rs` |
| `app.voice` | `core.settings` | `back/app/voice/listeners/session.rs`, `back/app/voice/listeners/talk/hpb.rs`, `back/app/voice/ownership.rs` |
| `app.voice` | `core.websocket` | `back/app/voice/deletion.rs`, `back/app/voice/hangup.rs`, `back/app/voice/listeners/outgoing.rs` |
| `app.work` | `app.agent` | `back/app/work/inference/process_operation.rs`, `back/app/work/legacy_recovery.rs`, `back/app/work/native_control.rs`, `back/app/work/native_create.rs`, `back/app/work/native_edit.rs`, `back/app/work/native_plan/activate.rs`, `back/app/work/native_plan/context.rs`, `back/app/work/native_plan/reserve.rs`, `back/app/work/native_plan/synthesis.rs`, `back/app/work/native_text.rs`, `back/app/work/native_text/catalog.rs`, `back/app/work/native_text/delegation.rs`, `back/app/work/native_text/external.rs`, `back/app/work/native_text/openai.rs`, `back/app/work/native_text/retry.rs`, `back/app/work/scheduled_admission.rs`, `back/app/work/skill_admission.rs` |
| `app.work` | `app.connection` | `back/app/work/native_text/delegation.rs`, `back/app/work/progress/conversation.rs`, `back/app/work/project.rs` |
| `app.work` | `app.contact` | `back/app/work/inference.rs`, `back/app/work/inference/tool_effects.rs`, `back/app/work/legacy_dispatch.rs`, `back/app/work/native_text.rs`, `back/app/work/native_text/chat_admission.rs`, `back/app/work/native_text/runtime/clarification.rs` |
| `app.work` | `app.conversation` | `back/app/work/inference.rs`, `back/app/work/native_read.rs` |
| `app.work` | `app.dispatch` | `back/app/work/inference.rs`, `back/app/work/legacy_dispatch.rs`, `back/app/work/native_create.rs`, `back/app/work/native_plan/activate.rs`, `back/app/work/native_plan/advance.rs`, `back/app/work/native_plan/collection.rs`, `back/app/work/native_plan/context.rs`, `back/app/work/native_plan/planner_output_validation.rs`, `back/app/work/native_plan/planner_prompt.rs`, `back/app/work/native_plan/retry.rs`, `back/app/work/native_plan/synthesis_input.rs`, `back/app/work/native_plan/validate.rs`, `back/app/work/native_plan/workflow/recovery.rs`, `back/app/work/native_text.rs`, `back/app/work/native_text/chat_admission.rs`, `back/app/work/native_text/decision.rs`, `back/app/work/native_text/openai.rs`, `back/app/work/native_text/runtime/historical.rs` |
| `app.work` | `app.dream` | `back/app/work/inference.rs`, `back/app/work/native_text/chat_admission/replacement.rs`, `back/app/work/native_text/delegation.rs`, `back/app/work/progress/amendment.rs`, `back/app/work/progress/conversation.rs` |
| `app.work` | `app.goal` | `back/app/work/inference.rs`, `back/app/work/native_control.rs`, `back/app/work/native_text.rs` |
| `app.work` | `app.harness` | `back/app/work/execution.rs`, `back/app/work/execution/claude.rs`, `back/app/work/inference.rs`, `back/app/work/inference/process_operation.rs`, `back/app/work/inference/tool_effects.rs`, `back/app/work/legacy_recovery.rs`, `back/app/work/native_budget.rs`, `back/app/work/native_control.rs`, `back/app/work/native_plan/planner_output_validation.rs`, `back/app/work/native_read/activity/checkpoints.rs`, `back/app/work/native_router.rs`, `back/app/work/native_text/context.rs`, `back/app/work/native_text/decision.rs`, `back/app/work/native_text/external.rs`, `back/app/work/native_text/runtime/deferred.rs`, `back/app/work/progress.rs`, `back/app/work/project.rs`, `back/app/work/scheduled_admission.rs` |
| `app.work` | `app.harnesses` | `back/app/work/native_text/chat_admission.rs`, `back/app/work/native_text/external.rs` |
| `app.work` | `app.incident` | `back/app/work/native_text/runtime.rs` |
| `app.work` | `app.llm` | `back/app/work/execution.rs`, `back/app/work/execution/approval.rs`, `back/app/work/execution/checkpoint.rs`, `back/app/work/native_control.rs`, `back/app/work/native_cost.rs`, `back/app/work/native_plan/reserve.rs`, `back/app/work/native_plan/synthesis.rs`, `back/app/work/native_text.rs`, `back/app/work/native_text/catalog.rs`, `back/app/work/native_text/chat_admission.rs`, `back/app/work/native_text/external.rs`, `back/app/work/native_text/external/children.rs`, `back/app/work/native_text/input.rs`, `back/app/work/native_text/retry.rs`, `back/app/work/native_text/retry/dispatch.rs`, `back/app/work/native_text/runtime.rs`, `back/app/work/result_content.rs` |
| `app.work` | `app.mcp` | `back/app/work/execution.rs`, `back/app/work/execution/approval.rs`, `back/app/work/execution/checkpoint.rs`, `back/app/work/inference/process_operation.rs`, `back/app/work/native_control.rs`, `back/app/work/native_plan/collection.rs`, `back/app/work/native_plan/reserve.rs`, `back/app/work/native_text/retry.rs`, `back/app/work/native_text/retry/approval.rs`, `back/app/work/native_text/runtime.rs` |
| `app.work` | `app.messenger` | `back/app/work/collaboration.rs`, `back/app/work/native_control.rs`, `back/app/work/native_text/runtime/clarification/planner.rs` |
| `app.work` | `app.process` | `back/app/work/inference.rs`, `back/app/work/native_text/openai.rs`, `back/app/work/replacement_worker/proof.rs` |
| `app.work` | `app.project` | `back/app/work/native_create.rs`, `back/app/work/native_text/initial.rs` |
| `app.work` | `app.realtime` | `back/app/work/control.rs` |
| `app.work` | `app.services` | `back/app/work/native_text/external.rs`, `back/app/work/native_text/external/children.rs`, `back/app/work/native_text/external/waiting.rs`, `back/app/work/skill_admission.rs` |
| `app.work` | `app.signals` | `back/app/work/control.rs`, `back/app/work/file_links.rs`, `back/app/work/legacy_dispatch.rs`, `back/app/work/legacy_recovery.rs`, `back/app/work/native_text/initial.rs`, `back/app/work/native_text/openai.rs`, `back/app/work/native_text/runtime.rs`, `back/app/work/replacement_worker.rs` |
| `app.work` | `app.skill` | `back/app/work/inference/tool_effects/service_skill.rs` |
| `app.work` | `app.topic` | `back/app/work/native_create.rs`, `back/app/work/native_edit.rs` |
| `app.work` | `bridge.openai_messages` | `back/app/work/native_text/external.rs` |
| `app.work` | `core.authorize` | `back/app/work/inference/process_operation.rs`, `back/app/work/native_read.rs`, `back/app/work/native_text/runtime/clarification.rs`, `back/app/work/native_text/runtime/clarification/planner.rs`, `back/app/work/progress/control.rs`, `back/app/work/progress/external.rs` |
| `app.work` | `core.dbadmin` | `back/app/work/dbadmin.rs`, `back/app/work/models.rs` |
| `app.work` | `core.editorial` | `back/app/work/native_create.rs`, `back/app/work/native_create/editorial.rs`, `back/app/work/native_read/activity.rs`, `back/app/work/native_text.rs`, `back/app/work/progress/read/diagnostics.rs`, `back/app/work/resources.rs`, `back/app/work/scheduled_admission.rs` |
| `app.work` | `core.health` | `back/app/work/native_text/runtime.rs` |
| `app.work` | `core.http` | `back/app/work/project.rs` |
| `app.work` | `core.params` | `back/app/work/execution/approval.rs`, `back/app/work/execution/checkpoint.rs`, `back/app/work/inference/process_operation.rs`, `back/app/work/inference/tool_effects.rs`, `back/app/work/native_budget.rs`, `back/app/work/native_create.rs`, `back/app/work/native_plan/activate.rs`, `back/app/work/native_plan/advance.rs`, `back/app/work/native_plan/context.rs`, `back/app/work/native_plan/reserve.rs`, `back/app/work/native_plan/synthesis.rs`, `back/app/work/native_plan/workflow.rs`, `back/app/work/native_plan/workflow/closing.rs`, `back/app/work/native_text.rs`, `back/app/work/native_text/catalog.rs`, `back/app/work/native_text/chat_admission.rs`, `back/app/work/native_text/delegation.rs`, `back/app/work/native_text/external.rs`, `back/app/work/native_text/runtime.rs`, `back/app/work/progress/external.rs`, `back/app/work/scheduled_admission.rs` |
| `app.work` | `core.user` | `back/app/work/native_control.rs`, `back/app/work/native_create.rs`, `back/app/work/native_read.rs`, `back/app/work/native_text.rs`, `back/app/work/native_text/retry.rs` |
| `app.work` | `core.websocket` | `back/app/work/collaboration.rs`, `back/app/work/control.rs`, `back/app/work/execution.rs`, `back/app/work/execution/approval.rs`, `back/app/work/native_control.rs`, `back/app/work/native_create.rs`, `back/app/work/native_create/process_wait.rs`, `back/app/work/native_edit.rs`, `back/app/work/native_plan/advance.rs`, `back/app/work/native_retention.rs`, `back/app/work/native_text.rs`, `back/app/work/native_text/delegation.rs`, `back/app/work/native_text/external.rs`, `back/app/work/native_text/external/children.rs`, `back/app/work/native_text/external/waiting.rs`, `back/app/work/native_text/initial.rs`, `back/app/work/native_text/retry.rs`, `back/app/work/native_text/retry/approval.rs`, `back/app/work/native_text/runtime.rs`, `back/app/work/native_text/runtime/active.rs`, `back/app/work/native_text/runtime/clarification.rs`, `back/app/work/native_text/runtime/clarification/planner.rs`, `back/app/work/native_text/runtime/pause.rs`, `back/app/work/progress.rs`, `back/app/work/progress/amendment.rs`, `back/app/work/scheduled_admission.rs`, `back/app/work/scheduled_admission/referrer.rs`, `back/app/work/service_deleted.rs` |
| `bridge.affine` | `core.params` | `back/bridge/affine.rs` |
| `bridge.affine` | `core.tls` | `back/bridge/affine.rs` |
| `bridge.anthropic` | `app.llm` | `back/bridge/anthropic/mod.rs` |
| `bridge.azure_speech` | `app.llm` | `back/bridge/azure_speech/mod.rs` |
| `bridge.calendar` | `app.calendar` | `back/bridge/calendar/rest.rs` |
| `bridge.calendar` | `core.tls` | `back/bridge/calendar/transport.rs` |
| `bridge.cerebras` | `app.llm` | `back/bridge/cerebras/mod.rs` |
| `bridge.claude_agent` | `app.conversation` | `back/bridge/claude_agent/execution.rs`, `back/bridge/claude_agent/session.rs`, `back/bridge/claude_agent/tools.rs` |
| `bridge.claude_agent` | `app.harness` | `back/bridge/claude_agent/execution.rs`, `back/bridge/claude_agent/steering.rs` |
| `bridge.claude_agent` | `app.llm` | `back/bridge/claude_agent/execution.rs` |
| `bridge.claude_agent` | `app.services` | `back/bridge/claude_agent/session.rs`, `back/bridge/claude_agent/session/pending.rs`, `back/bridge/claude_agent/tools.rs` |
| `bridge.claude_agent` | `core.params` | `back/bridge/claude_agent/tools.rs` |
| `bridge.cohere` | `app.llm` | `back/bridge/cohere/mod.rs` |
| `bridge.deepseek` | `app.llm` | `back/bridge/deepseek/mod.rs` |
| `bridge.elevenlabs` | `app.llm` | `back/bridge/elevenlabs/mod.rs` |
| `bridge.elevenlabs` | `app.multimedia` | `back/bridge/elevenlabs/generation.rs` |
| `bridge.elevenlabs` | `core.allocation_capacity` | `back/bridge/elevenlabs/realtime.rs` |
| `bridge.elevenlabs` | `core.settings` | `back/bridge/elevenlabs/realtime.rs` |
| `bridge.fireworks` | `app.image` | `back/bridge/fireworks/native_image.rs` |
| `bridge.fireworks` | `app.llm` | `back/bridge/fireworks/mod.rs` |
| `bridge.google` | `app.image` | `back/bridge/google/native_image.rs`, `back/bridge/google/native_image/sizes.rs` |
| `bridge.google` | `app.llm` | `back/bridge/google/mod.rs` |
| `bridge.groq` | `app.llm` | `back/bridge/groq/mod.rs` |
| `bridge.huggingface` | `app.image` | `back/bridge/huggingface/native_image.rs` |
| `bridge.huggingface` | `app.llm` | `back/bridge/huggingface/mod.rs` |
| `bridge.huggingface` | `core.http` | `back/bridge/huggingface/audio.rs` |
| `bridge.mail` | `app.connection` | `back/bridge/mail/administration.rs`, `back/bridge/mail/agent.rs`, `back/bridge/mail/browser.rs`, `back/bridge/mail/indexed.rs`, `back/bridge/mail/personal.rs`, `back/bridge/mail/personal/accounts.rs`, `back/bridge/mail/personal/folders.rs`, `back/bridge/mail/personal/submission/scheduled.rs`, `back/bridge/mail/personal/sync.rs` |
| `bridge.mail` | `app.contact` | `back/bridge/mail/agent/read.rs`, `back/bridge/mail/journal/outbound/review.rs` |
| `bridge.mail` | `app.document` | `back/bridge/mail/agent/outbound/attachments.rs` |
| `bridge.mail` | `app.messenger` | `back/bridge/mail/approval_notifications.rs`, `back/bridge/mail/journal/outbound/review.rs` |
| `bridge.mail` | `app.process` | `back/bridge/mail/journal/operations.rs` |
| `bridge.mail` | `app.services` | `back/bridge/mail/agent.rs`, `back/bridge/mail/agent/approval.rs`, `back/bridge/mail/agent/outbound.rs`, `back/bridge/mail/agent/outbound/origin.rs`, `back/bridge/mail/agent/read.rs`, `back/bridge/mail/browser.rs`, `back/bridge/mail/imap/search/change.rs`, `back/bridge/mail/personal.rs` |
| `bridge.mail` | `app.signals` | `back/bridge/mail/personal/submission/scheduled.rs` |
| `bridge.mail` | `app.work` | `back/bridge/mail/agent/outbound/attachments.rs`, `back/bridge/mail/journal/operations.rs` |
| `bridge.mail` | `core.authorize` | `back/bridge/mail/approval_notifications.rs`, `back/bridge/mail/personal/workspace.rs` |
| `bridge.mail` | `core.dbadmin` | `back/bridge/mail/dbadmin.rs`, `back/bridge/mail/models.rs` |
| `bridge.mail` | `core.events` | `back/bridge/mail/journal/outbound/review.rs` |
| `bridge.mail` | `core.health` | `back/bridge/mail/personal/submission/scheduled.rs`, `back/bridge/mail/personal/watching.rs` |
| `bridge.mail` | `core.http` | `back/bridge/mail/diagnostic.rs`, `back/bridge/mail/mod.rs` |
| `bridge.mail` | `core.params` | `back/bridge/mail/agent.rs`, `back/bridge/mail/diagnostic.rs`, `back/bridge/mail/indexed.rs`, `back/bridge/mail/personal/cache.rs`, `back/bridge/mail/personal/drafts.rs` |
| `bridge.mail` | `core.storage` | `back/bridge/mail/personal/submission.rs` |
| `bridge.mail` | `core.tls` | `back/bridge/mail/imap.rs`, `back/bridge/mail/imap/fixture.rs` |
| `bridge.mail` | `core.user` | `back/bridge/mail/administration/access.rs`, `back/bridge/mail/agent/outbound.rs`, `back/bridge/mail/agent/outbound/message.rs`, `back/bridge/mail/browser.rs`, `back/bridge/mail/diagnostic.rs`, `back/bridge/mail/journal/outbound.rs`, `back/bridge/mail/smtp.rs` |
| `bridge.mail` | `core.websocket` | `back/bridge/mail/personal/cache.rs`, `back/bridge/mail/personal/submission/scheduled.rs` |
| `bridge.mammouth` | `app.image` | `back/bridge/mammouth/native_image.rs` |
| `bridge.mammouth` | `app.llm` | `back/bridge/mammouth/mod.rs` |
| `bridge.matrix` | `app.messenger` | `back/bridge/matrix/directory.rs`, `back/bridge/matrix/incoming/message.rs`, `back/bridge/matrix/response.rs` |
| `bridge.matrix` | `app.voice` | `back/bridge/matrix/voice.rs`, `back/bridge/matrix/voice/outgoing.rs` |
| `bridge.matrix` | `core.http` | `back/bridge/matrix/incoming.rs`, `back/bridge/matrix/response.rs`, `back/bridge/matrix/voice.rs` |
| `bridge.matrix` | `core.params` | `back/bridge/matrix/incoming.rs` |
| `bridge.matrix` | `core.tls` | `back/bridge/matrix/voice.rs` |
| `bridge.mistral` | `app.llm` | `back/bridge/mistral/mod.rs` |
| `bridge.models_dev` | `app.llm` | `back/bridge/models_dev/catalog.rs` |
| `bridge.models_dev` | `core.http` | `back/bridge/models_dev/catalog.rs` |
| `bridge.models_dev` | `core.settings` | `back/bridge/models_dev/catalog.rs` |
| `bridge.n8n` | `app.process` | `back/bridge/n8n/configuration.rs` |
| `bridge.n8n` | `core.params` | `back/bridge/n8n/configuration.rs` |
| `bridge.n8n` | `core.tls` | `back/bridge/n8n/client.rs` |
| `bridge.nextcloud` | `app.messenger` | `back/bridge/nextcloud/directory.rs`, `back/bridge/nextcloud/history.rs`, `back/bridge/nextcloud/talk.rs` |
| `bridge.nextcloud` | `app.signals` | `back/bridge/nextcloud/talk/inbox.rs` |
| `bridge.nextcloud` | `bridge.file_locator` | `back/bridge/nextcloud/directory.rs`, `back/bridge/nextcloud/webdav.rs`, `back/bridge/nextcloud/webdav/mutation.rs` |
| `bridge.nextcloud` | `core.http` | `back/bridge/nextcloud/history.rs` |
| `bridge.nextcloud` | `core.params` | `back/bridge/nextcloud/talk/inbox.rs` |
| `bridge.nextcloud` | `core.settings` | `back/bridge/nextcloud/talk.rs` |
| `bridge.nextcloud` | `core.tls` | `back/bridge/nextcloud/webdav.rs` |
| `bridge.nvidia` | `app.llm` | `back/bridge/nvidia/mod.rs` |
| `bridge.one_bot` | `app.conversation` | `back/bridge/one_bot/directory/messages.rs` |
| `bridge.one_bot` | `app.messenger` | `back/bridge/one_bot/directory/archive.rs`, `back/bridge/one_bot/directory/messages.rs` |
| `bridge.one_bot` | `app.signals` | `back/bridge/one_bot/directory/transport.rs` |
| `bridge.one_bot` | `core.allocation_capacity` | `back/bridge/one_bot/directory/transport.rs` |
| `bridge.one_bot` | `core.http` | `back/bridge/one_bot/directory.rs` |
| `bridge.one_bot` | `core.params` | `back/bridge/one_bot/directory.rs` |
| `bridge.one_bot` | `core.settings` | `back/bridge/one_bot/directory/transport.rs` |
| `bridge.openai` | `app.image` | `back/bridge/openai/native_image.rs` |
| `bridge.openai` | `app.llm` | `back/bridge/openai/codex/catalog.rs`, `back/bridge/openai/codex/catalog/device.rs`, `back/bridge/openai/mod.rs` |
| `bridge.openai` | `app.voice` | `back/bridge/openai/realtime.rs` |
| `bridge.openai` | `core.allocation_capacity` | `back/bridge/openai/realtime.rs` |
| `bridge.openai` | `core.http` | `back/bridge/openai/codex/catalog.rs`, `back/bridge/openai/codex/catalog/device.rs`, `back/bridge/openai/codex/oauth.rs` |
| `bridge.openai` | `core.params` | `back/bridge/openai/codex/oauth.rs` |
| `bridge.openai` | `core.settings` | `back/bridge/openai/realtime.rs` |
| `bridge.openai` | `core.store` | `back/bridge/openai/codex/catalog/device.rs`, `back/bridge/openai/codex/oauth.rs` |
| `bridge.openai_messages` | `app.harness` | `back/bridge/openai_messages/mod.rs`, `back/bridge/openai_messages/trace.rs` |
| `bridge.openrouter` | `app.image` | `back/bridge/openrouter/native_image.rs` |
| `bridge.openrouter` | `app.llm` | `back/bridge/openrouter/mod.rs` |
| `bridge.openrouter` | `app.multimedia` | `back/bridge/openrouter/generation.rs` |
| `bridge.openrouter` | `core.http` | `back/bridge/openrouter/native_image/capabilities.rs` |
| `bridge.perplexity` | `app.llm` | `back/bridge/perplexity/mod.rs` |
| `bridge.samba` | `bridge.file_locator` | `back/bridge/samba/client.rs` |
| `bridge.samba` | `core.storage` | `back/bridge/samba/client.rs` |
| `bridge.sunoapi` | `app.llm` | `back/bridge/sunoapi/mod.rs` |
| `bridge.sunoapi` | `app.multimedia` | `back/bridge/sunoapi/generation.rs` |
| `bridge.systemone` | `app.harness` | `back/bridge/systemone/mod.rs` |
| `bridge.telegram` | `app.connection` | `back/bridge/telegram/live/archive.rs` |
| `bridge.telegram` | `app.messenger` | `back/bridge/telegram/inbound.rs`, `back/bridge/telegram/live.rs`, `back/bridge/telegram/live/archive.rs`, `back/bridge/telegram/live/response.rs` |
| `bridge.telegram` | `core.http` | `back/bridge/telegram/polling.rs` |
| `bridge.telegram` | `core.tls` | `back/bridge/telegram/polling.rs` |
| `bridge.together` | `app.llm` | `back/bridge/together/mod.rs` |
| `bridge.whatsapp` | `app.connection` | `back/bridge/whatsapp/archive.rs`, `back/bridge/whatsapp/verification.rs` |
| `bridge.whatsapp` | `app.messenger` | `back/bridge/whatsapp/archive.rs`, `back/bridge/whatsapp/response.rs` |
| `bridge.whatsapp` | `app.services` | `back/bridge/whatsapp/verification.rs` |
| `bridge.xai` | `app.llm` | `back/bridge/xai/mod.rs` |
| `core.authorize` | `core.dbadmin` | `back/core/authorize/migration.rs`, `back/core/authorize/models.rs` |
| `core.authorize` | `core.events` | `back/core/authorize/catalogue_admin.rs` |
| `core.authorize` | `core.params` | `back/core/authorize/accessors.rs` |
| `core.authorize` | `core.store` | `back/core/authorize/catalogue.rs` |
| `core.authorize` | `core.user` | `back/core/authorize/audience.rs`, `back/core/authorize/mod.rs` |
| `core.dbadmin` | `core.backup_validation` | `back/core/dbadmin/volume/python.rs` |
| `core.dbadmin` | `core.params` | `back/core/dbadmin/volume.rs` |
| `core.dbadmin` | `core.settings` | `back/core/dbadmin/backup/postgres.rs`, `back/core/dbadmin/driver/postgresql/connection.rs`, `back/core/dbadmin/volume.rs` |
| `core.dbadmin` | `core.store` | `back/core/dbadmin/dataset.rs`, `back/core/dbadmin/mod.rs`, `back/core/dbadmin/table.rs`, `back/core/dbadmin/table/load.rs` |
| `core.editorial` | `core.decimal_digit` | `back/core/editorial/fragment/attributes.rs`, `back/core/editorial/fragment/normalize.rs` |
| `core.health` | `core.settings` | `back/core/health.rs` |
| `core.http` | `core.buffers` | `back/core/http/body.rs` |
| `core.http` | `core.settings` | `back/core/http.rs`, `back/core/http/rate_limit.rs` |
| `core.outbound_https` | `core.http` | `back/core/outbound_https.rs` |
| `core.outbound_https` | `core.settings` | `back/core/outbound_https.rs` |
| `core.outbound_https` | `core.tls` | `back/core/outbound_https.rs` |
| `core.params` | `core.dbadmin` | `back/core/params/mod.rs`, `back/core/params/models.rs` |
| `core.params` | `core.events` | `back/core/params/routes.rs` |
| `core.params` | `core.store` | `back/core/params/store.rs` |
| `core.params` | `core.user` | `back/core/params/definitions.rs` |
| `core.release` | `core.storage` | `back/core/release/compose.rs` |
| `core.storage` | `core.dbadmin` | `back/core/storage/identity.rs`, `back/core/storage/models.rs` |
| `core.storage` | `core.params` | `back/core/storage/disk.rs` |
| `core.team` | `core.dbadmin` | `back/core/team/models.rs` |
| `core.team` | `core.events` | `back/core/team/administration.rs` |
| `core.team` | `core.store` | `back/core/team/administration.rs`, `back/core/team/catalogue.rs` |
| `core.user` | `core.authorize` | `back/core/user/mod.rs`, `back/core/user/session_reads.rs` |
| `core.user` | `core.dbadmin` | `back/core/user/models.rs`, `back/core/user/sessions.rs` |
| `core.user` | `core.events` | `back/core/user/accounts.rs`, `back/core/user/avatars.rs`, `back/core/user/invitations.rs` |
| `core.user` | `core.http` | `back/core/user/avatars.rs`, `back/core/user/bearer.rs`, `back/core/user/login.rs`, `back/core/user/mod.rs`, `back/core/user/password.rs`, `back/core/user/tokens.rs` |
| `core.user` | `core.store` | `back/core/user/directory.rs` |
| `core.user` | `core.team` | `back/core/user/accounts.rs` |
| `core.user` | `core.tls` | `back/core/user/login.rs`, `back/core/user/session_reads.rs`, `back/core/user/smtp/kerberos.rs` |

## Dépendances frontend inter-modules

| Source | Cible | Fichiers |
|---|---|---|
| `app/agent` | `core/api` | `front/app/agent/components/AgentAvatar.vue`, `front/app/agent/components/AgentSelect.vue`, `front/app/agent/composables/useAgentMcp.ts`, `front/app/agent/services/agentDialogueService.ts`, `front/app/agent/services/agentSelectionService.ts`, `front/app/agent/services/agentService.ts`, `front/app/agent/services/mcpTokenService.ts`, `front/app/agent/services/teamService.ts`, `front/app/agent/stores/agentStore.ts` |
| `app/agent` | `core/authorize` | `front/app/agent/components/AgentTitlesPanel.vue`, `front/app/agent/navigation.ts` |
| `app/agent` | `core/navigation` | `front/app/agent/navigation.ts` |
| `app/agent` | `core/team` | `front/app/agent/components/TeamAgentMembers.vue`, `front/app/agent/stores/agentStore.ts`, `front/app/agent/team.ts` |
| `app/agent` | `core/util` | `front/app/agent/components/AgentAvatar.vue`, `front/app/agent/components/AgentCard.vue`, `front/app/agent/components/AgentMcpPanel.vue`, `front/app/agent/components/AgentSelect.vue`, `front/app/agent/components/AgentTitlesPanel.vue`, `front/app/agent/components/AvatarGenerationDialog.vue`, `front/app/agent/composables/useAgentChoices.ts`, `front/app/agent/composables/useAgentMcp.ts`, `front/app/agent/index.ts`, `front/app/agent/richContent.ts`, `front/app/agent/services/agentDialogueService.ts`, `front/app/agent/services/agentOptionGroups.ts`, `front/app/agent/services/agentService.ts`, `front/app/agent/services/teamService.ts`, `front/app/agent/stores/agentStore.ts`, `front/app/agent/team.ts` |
| `app/browser` | `app/connection` | `front/app/browser/stores/browserSettingsStore.ts` |
| `app/browser` | `core/api` | `front/app/browser/services/browserService.ts`, `front/app/browser/stores/browserSettingsStore.ts` |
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
| `app/calendar` | `core/util` | `front/app/calendar/calendarDates.ts`, `front/app/calendar/components/CalendarBoard.vue`, `front/app/calendar/components/CalendarColorSelect.vue`, `front/app/calendar/components/CalendarConfirmDialog.vue`, `front/app/calendar/components/CalendarEventChip.vue`, `front/app/calendar/components/CalendarEventEditor.vue`, `front/app/calendar/components/CalendarEventPanel.vue`, `front/app/calendar/components/CalendarEventWorkItems.vue`, `front/app/calendar/components/CalendarResourceDialog.vue`, `front/app/calendar/components/CalendarRowMenu.vue`, `front/app/calendar/components/CalendarSettings.vue`, `front/app/calendar/components/CalendarSyncMonitor.vue`, `front/app/calendar/components/CalendarWorkspace.vue`, `front/app/calendar/presentation.ts`, `front/app/calendar/richContent.ts`, `front/app/calendar/stores/calendarCatalogueStore.ts` |
| `app/chat` | `app/agent` | `front/app/chat/components/RoomCreateDialog.vue`, `front/app/chat/components/RoomList.vue`, `front/app/chat/services/chatService.ts`, `front/app/chat/types.ts` |
| `app/chat` | `app/conversation` | `front/app/chat/components/AgentExecutionTrace.vue` |
| `app/chat` | `app/file_share` | `front/app/chat/components/Composer.vue` |
| `app/chat` | `app/project` | `front/app/chat/components/Composer.vue`, `front/app/chat/components/MessageResourcePreviews.vue` |
| `app/chat` | `app/topic` | `front/app/chat/components/AgentWorkItemsPanel.vue`, `front/app/chat/components/Composer.vue`, `front/app/chat/components/MessageTimeline.vue`, `front/app/chat/components/RoomCreateDialog.vue`, `front/app/chat/components/RoomPreferencesDialog.vue` |
| `app/chat` | `app/work` | `front/app/chat/components/AgentExecutionTrace.vue`, `front/app/chat/components/AgentWorkItemsPanel.vue`, `front/app/chat/components/CompactWorkOperations.vue`, `front/app/chat/liveState.ts`, `front/app/chat/runtimeState.ts`, `front/app/chat/types.ts`, `front/app/chat/useChatHomeActivity.ts` |
| `app/chat` | `core/api` | `front/app/chat/availability.ts`, `front/app/chat/code/services/codeService.ts`, `front/app/chat/components/AgentExecutionTrace.vue`, `front/app/chat/components/AgentWorkItemsPanel.vue`, `front/app/chat/components/ChatIdentityMappings.vue`, `front/app/chat/components/ChatNotificationBootstrap.vue`, `front/app/chat/components/ConversationDocumentsPanel.vue`, `front/app/chat/components/ConversationProcessesPanel.vue`, `front/app/chat/components/EmbeddedConversationPanel.vue`, `front/app/chat/components/MessageTimeline.vue`, `front/app/chat/pages/index.vue`, `front/app/chat/services/chatService.ts`, `front/app/chat/stores/chat.ts`, `front/app/chat/stores/inbox.ts`, `front/app/chat/useChatAvatar.ts`, `front/app/chat/useChatHomeActivity.ts`, `front/app/chat/useComposerDraft.ts` |
| `app/chat` | `core/authorize` | `front/app/chat/availability.ts`, `front/app/chat/code/components/CodeWorkspaceDialog.vue`, `front/app/chat/components/AgentExecutionTrace.vue`, `front/app/chat/components/AgentWorkItemsPanel.vue`, `front/app/chat/components/ChatNotificationBootstrap.vue`, `front/app/chat/components/Composer.vue`, `front/app/chat/components/EmbeddedConversationPanel.vue`, `front/app/chat/components/InteractionChoice.vue`, `front/app/chat/components/MessageResourcePreviews.vue`, `front/app/chat/components/MessageTimeline.vue`, `front/app/chat/navigation.ts`, `front/app/chat/pages/index.vue`, `front/app/chat/stores/chat.ts` |
| `app/chat` | `core/navigation` | `front/app/chat/navigation.ts`, `front/app/chat/pages/index.vue` |
| `app/chat` | `core/params` | `front/app/chat/settings.ts` |
| `app/chat` | `core/user` | `front/app/chat/code/components/CodeEditorHost.vue`, `front/app/chat/components/ChatProfilePreferences.vue`, `front/app/chat/components/MessageResourcePreviews.vue`, `front/app/chat/components/RoomList.vue`, `front/app/chat/pages/index.vue`, `front/app/chat/useComposerDraft.ts` |
| `app/chat` | `core/util` | `front/app/chat/code/components/CodeWorkspaceDialog.vue`, `front/app/chat/code/components/CodeWorkspacePane.vue`, `front/app/chat/code/components/RepositoryBrowser.vue`, `front/app/chat/components/AgentWorkItemsPanel.vue`, `front/app/chat/components/ChatDocumentPane.vue`, `front/app/chat/components/ChatDocumentSearchDialog.vue`, `front/app/chat/components/ChatExecutionDetails.vue`, `front/app/chat/components/Composer.vue`, `front/app/chat/components/ConversationDocumentDialog.vue`, `front/app/chat/components/ConversationDocumentsPanel.vue`, `front/app/chat/components/ConversationProcessDialog.vue`, `front/app/chat/components/ConversationProcessesPanel.vue`, `front/app/chat/components/DeepExecutionTrace.vue`, `front/app/chat/components/EmbeddedConversationPanel.vue`, `front/app/chat/components/InteractionChoice.vue`, `front/app/chat/components/InternalParticipantAvatar.vue`, `front/app/chat/components/MarkdownAttachmentPreview.vue`, `front/app/chat/components/MessageResourcePreviews.vue`, `front/app/chat/components/MessageTimeline.vue`, `front/app/chat/components/RoomCreateDialog.vue`, `front/app/chat/components/RoomList.vue`, `front/app/chat/components/RoomPreferencesDialog.vue`, `front/app/chat/components/SafeMessageContent.vue`, `front/app/chat/conversationPanel.ts`, `front/app/chat/pages/index.vue`, `front/app/chat/richContent.ts`, `front/app/chat/services/chatService.ts`, `front/app/chat/stores/chat.ts`, `front/app/chat/useChatAvatar.ts`, `front/app/chat/useDeepConversation.ts` |
| `app/chat` | `core/websocket` | `front/app/chat/components/AgentExecutionTrace.vue`, `front/app/chat/components/AgentWorkItemsPanel.vue`, `front/app/chat/components/ConversationDocumentsPanel.vue`, `front/app/chat/components/ConversationProcessesPanel.vue`, `front/app/chat/components/EmbeddedConversationPanel.vue`, `front/app/chat/pages/index.vue`, `front/app/chat/stores/chat.ts`, `front/app/chat/stores/inbox.ts`, `front/app/chat/useChatHomeActivity.ts`, `front/app/chat/useDeepConversation.ts`, `front/app/chat/useMessagePreviewFreshness.ts` |
| `app/connection` | `app/agent` | `front/app/connection/components/ActionAuthorizations.vue`, `front/app/connection/components/AuthorizationManager.vue`, `front/app/connection/components/ConnectionForm.vue`, `front/app/connection/components/ConnectionList.vue`, `front/app/connection/components/MailInboundJournal.vue`, `front/app/connection/components/RuntimePermissions.vue`, `front/app/connection/components/webmail/MailAccountAvatar.vue`, `front/app/connection/index.ts`, `front/app/connection/pages/permissions.vue`, `front/app/connection/services/permissionDashboardSources.ts` |
| `app/connection` | `app/calendar` | `front/app/connection/pages/calendars.vue`, `front/app/connection/services/calendarService.ts` |
| `app/connection` | `app/console` | `front/app/connection/components/ConnectionForm.vue`, `front/app/connection/components/ConsoleSoftwareBadges.vue` |
| `app/connection` | `app/services` | `front/app/connection/components/AuthorizationManager.vue`, `front/app/connection/components/ConnectionForm.vue`, `front/app/connection/components/ConnectionList.vue`, `front/app/connection/services/connectionService.ts`, `front/app/connection/services/permissionDashboardSources.ts` |
| `app/connection` | `core/api` | `front/app/connection/availability.ts`, `front/app/connection/components/McpOAuthConnection.vue`, `front/app/connection/components/webmail/MailComposer.vue`, `front/app/connection/components/webmail/WebmailPanel.vue`, `front/app/connection/pages/oauth-callback.vue`, `front/app/connection/pages/permissions.vue`, `front/app/connection/services/connectionService.ts`, `front/app/connection/services/mailService.ts`, `front/app/connection/services/mcpOAuthService.ts`, `front/app/connection/services/permissionDashboardSources.ts`, `front/app/connection/services/permissionService.ts`, `front/app/connection/services/webmail.ts`, `front/app/connection/stores/connectionStore.ts` |
| `app/connection` | `core/authorize` | `front/app/connection/availability.ts`, `front/app/connection/components/ActionAuthorizations.vue`, `front/app/connection/components/AuthorizationManager.vue`, `front/app/connection/components/ConnectionForm.vue`, `front/app/connection/components/ConnectionList.vue`, `front/app/connection/components/MailInboundJournal.vue`, `front/app/connection/components/PermissionDashboardPanel.vue`, `front/app/connection/components/RuntimePermissions.vue`, `front/app/connection/components/webmail/MailComposer.vue`, `front/app/connection/components/webmail/MailOperations.vue`, `front/app/connection/components/webmail/MailReader.vue`, `front/app/connection/components/webmail/WebmailPanel.vue`, `front/app/connection/navigation.ts`, `front/app/connection/services/permissionDashboardSources.ts`, `front/app/connection/useMailApprovers.ts` |
| `app/connection` | `core/navigation` | `front/app/connection/navigation.ts`, `front/app/connection/pages/mail.vue` |
| `app/connection` | `core/util` | `front/app/connection/availability.ts`, `front/app/connection/components/ActionAuthorizations.vue`, `front/app/connection/components/AuthorizationManager.vue`, `front/app/connection/components/ConnectionForm.vue`, `front/app/connection/components/ConnectionList.vue`, `front/app/connection/components/ConnectionTestButton.vue`, `front/app/connection/components/ConsoleSoftwareBadges.vue`, `front/app/connection/components/FunctionPolicyToggle.vue`, `front/app/connection/components/MailInboundJournal.vue`, `front/app/connection/components/PermissionToolBrowser.vue`, `front/app/connection/components/RuntimePermissions.vue`, `front/app/connection/components/webmail/MailAccountAvatar.vue`, `front/app/connection/components/webmail/MailActions.vue`, `front/app/connection/components/webmail/MailComposer.vue`, `front/app/connection/components/webmail/MailFolders.vue`, `front/app/connection/components/webmail/MailOperations.vue`, `front/app/connection/components/webmail/MailPanes.vue`, `front/app/connection/components/webmail/MailPreferences.vue`, `front/app/connection/components/webmail/MailReader.vue`, `front/app/connection/components/webmail/MailSnooze.vue`, `front/app/connection/components/webmail/MailboxView.vue`, `front/app/connection/index.ts`, `front/app/connection/pages/mail.vue`, `front/app/connection/pages/permissions.vue`, `front/app/connection/permissionPresentation.ts`, `front/app/connection/services/connectionService.ts`, `front/app/connection/services/mailService.ts`, `front/app/connection/services/webmail.ts`, `front/app/connection/stores/connectionStore.ts` |
| `app/console` | `core/api` | `front/app/console/navigation.ts`, `front/app/console/services/consoleService.ts`, `front/app/console/stores/consoleStore.ts` |
| `app/console` | `core/authorize` | `front/app/console/navigation.ts`, `front/app/console/pages/executor.vue` |
| `app/console` | `core/navigation` | `front/app/console/navigation.ts`, `front/app/console/pages/executor.vue` |
| `app/console` | `core/util` | `front/app/console/pages/executor.vue`, `front/app/console/services/consoleService.ts`, `front/app/console/stores/consoleStore.ts` |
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
| `app/document` | `core/api` | `front/app/document/components/DocumentBulkList.vue`, `front/app/document/components/DocumentClassificationActions.vue`, `front/app/document/components/DocumentEditor.vue`, `front/app/document/components/DocumentImportDialog.vue`, `front/app/document/components/DocumentLibraryNavigation.vue`, `front/app/document/components/DocumentResourceEmbed.vue`, `front/app/document/services/documentService.ts`, `front/app/document/stores/documentIcons.ts`, `front/app/document/stores/documentMutations.ts` |
| `app/document` | `core/authorize` | `front/app/document/components/DocumentBulkList.vue`, `front/app/document/components/DocumentClassificationActions.vue`, `front/app/document/components/DocumentEditor.vue`, `front/app/document/components/DocumentImportDialog.vue`, `front/app/document/components/DocumentLibraryNavigation.vue`, `front/app/document/components/DocumentLibraryPage.vue`, `front/app/document/components/DocumentRowMenu.vue`, `front/app/document/components/DocumentTagRow.vue`, `front/app/document/components/DocumentThumbnail.vue`, `front/app/document/components/DocumentTopicNavigation.vue`, `front/app/document/navigation.ts`, `front/app/document/stores/documentIcons.ts` |
| `app/document` | `core/navigation` | `front/app/document/components/DocumentLibraryNavigation.vue`, `front/app/document/components/DocumentLibraryPage.vue`, `front/app/document/components/DocumentTopicNavigation.vue`, `front/app/document/navigation.ts` |
| `app/document` | `core/user` | `front/app/document/components/DocumentEditor.vue`, `front/app/document/components/DocumentLibraryNavigation.vue` |
| `app/document` | `core/util` | `front/app/document/components/DocumentApplication.vue`, `front/app/document/components/DocumentApplicationBlock.vue`, `front/app/document/components/DocumentAttachments.vue`, `front/app/document/components/DocumentBulkDialog.vue`, `front/app/document/components/DocumentBulkList.vue`, `front/app/document/components/DocumentClassificationActions.vue`, `front/app/document/components/DocumentDialog.vue`, `front/app/document/components/DocumentEditor.vue`, `front/app/document/components/DocumentFolderCollection.vue`, `front/app/document/components/DocumentFolderSelect.vue`, `front/app/document/components/DocumentFolderThumbnail.vue`, `front/app/document/components/DocumentFormatsDialog.vue`, `front/app/document/components/DocumentHistoryDialog.vue`, `front/app/document/components/DocumentImportDialog.vue`, `front/app/document/components/DocumentLibraryDocument.vue`, `front/app/document/components/DocumentLibraryNavigation.vue`, `front/app/document/components/DocumentLibraryPage.vue`, `front/app/document/components/DocumentResourceEmbed.vue`, `front/app/document/components/DocumentRowMenu.vue`, `front/app/document/components/DocumentSharingPanel.vue`, `front/app/document/components/DocumentSummaryPanel.vue`, `front/app/document/components/DocumentTagIcon.vue`, `front/app/document/components/DocumentTagIconPicker.vue`, `front/app/document/components/DocumentTagRow.vue`, `front/app/document/components/DocumentTextEmbed.vue`, `front/app/document/components/DocumentThumbnail.vue`, `front/app/document/components/DocumentTopicNavigation.vue`, `front/app/document/data/ContentEditor.vue`, `front/app/document/data/index.ts`, `front/app/document/documentAppLibraries.ts`, `front/app/document/documentAppResources.ts`, `front/app/document/documentAppSandbox.ts`, `front/app/document/documentEditor.ts`, `front/app/document/documentFolders.ts`, `front/app/document/documentFormats.ts`, `front/app/document/facade.ts`, `front/app/document/index.ts`, `front/app/document/libraryShortcuts.ts`, `front/app/document/mindmap/MindMapEditor.vue`, `front/app/document/mindmap/content.ts`, `front/app/document/mindmap/graphic.ts`, `front/app/document/mindmap/search.ts`, `front/app/document/pluginHost.ts`, `front/app/document/richContent.ts`, `front/app/document/services/documentService.ts`, `front/app/document/stores/documentFormatStore.ts`, `front/app/document/stores/documentIcons.ts`, `front/app/document/tagEmojiCatalog.ts`, `front/app/document/tagIcon.ts`, `front/app/document/text/index.ts`, `front/app/document/useDocumentBranches.ts` |
| `app/document` | `core/websocket` | `front/app/document/components/DocumentApplication.vue`, `front/app/document/components/DocumentBulkList.vue`, `front/app/document/components/DocumentEditor.vue`, `front/app/document/components/DocumentLibraryNavigation.vue`, `front/app/document/components/DocumentLibraryPage.vue`, `front/app/document/components/DocumentResourceEmbed.vue`, `front/app/document/components/DocumentThumbnail.vue`, `front/app/document/stores/documentIcons.ts` |
| `app/dream` | `app/llm` | `front/app/dream/pages/index.vue`, `front/app/dream/types.ts` |
| `app/dream` | `core/api` | `front/app/dream/components/EventPanel.vue`, `front/app/dream/components/useEventPage.ts`, `front/app/dream/pages/index.vue`, `front/app/dream/services/dreamService.ts`, `front/app/dream/services/eventService.ts` |
| `app/dream` | `core/authorize` | `front/app/dream/navigation.ts`, `front/app/dream/pages/index.vue` |
| `app/dream` | `core/navigation` | `front/app/dream/navigation.ts`, `front/app/dream/pages/index.vue` |
| `app/dream` | `core/util` | `front/app/dream/components/EventDeliveryList.vue`, `front/app/dream/components/EventDiagnostics.vue`, `front/app/dream/components/EventPanel.vue`, `front/app/dream/components/EventRule.vue`, `front/app/dream/components/EventTrace.vue`, `front/app/dream/pages/index.vue` |
| `app/dream` | `core/websocket` | `front/app/dream/pages/index.vue` |
| `app/file_share` | `app/agent` | `front/app/file_share/components/FileIndexSettings.vue`, `front/app/file_share/components/FileTile.vue`, `front/app/file_share/pages/index.vue` |
| `app/file_share` | `core/api` | `front/app/file_share/components/FileEntryActions.vue`, `front/app/file_share/pages/index.vue`, `front/app/file_share/pages/settings.vue`, `front/app/file_share/services/fileBrowserService.ts`, `front/app/file_share/services/fileIndexService.ts`, `front/app/file_share/services/mailBrowserService.ts`, `front/app/file_share/services/personalFiles.ts` |
| `app/file_share` | `core/authorize` | `front/app/file_share/components/FileEntryActions.vue`, `front/app/file_share/components/FileIndexSettings.vue`, `front/app/file_share/components/PersonalFileBrowser.vue`, `front/app/file_share/navigation.ts`, `front/app/file_share/pages/settings.vue` |
| `app/file_share` | `core/navigation` | `front/app/file_share/navigation.ts` |
| `app/file_share` | `core/util` | `front/app/file_share/components/AgentFileBrowser.vue`, `front/app/file_share/components/FileEntryActions.vue`, `front/app/file_share/components/FileIndexPanel.vue`, `front/app/file_share/components/FileTile.vue`, `front/app/file_share/components/MailMessageDialog.vue`, `front/app/file_share/components/PendingAttachmentList.vue`, `front/app/file_share/components/PendingAttachmentThumbnail.vue`, `front/app/file_share/components/PersonalFileBrowser.vue`, `front/app/file_share/pages/index.vue`, `front/app/file_share/pages/settings.vue`, `front/app/file_share/presentation.ts`, `front/app/file_share/richContent.ts`, `front/app/file_share/services/fileBrowserService.ts`, `front/app/file_share/stores/fileSchemeStore.ts` |
| `app/file_share` | `core/websocket` | `front/app/file_share/components/AgentFileBrowser.vue`, `front/app/file_share/useFileRevalidation.ts` |
| `app/goal` | `app/agent` | `front/app/goal/components/GoalOverview.vue`, `front/app/goal/pages/index.vue` |
| `app/goal` | `core/api` | `front/app/goal/components/GoalCategoryManager.vue`, `front/app/goal/pages/index.vue`, `front/app/goal/services/categoryService.ts`, `front/app/goal/services/goalService.ts`, `front/app/goal/stores/goalStore.ts` |
| `app/goal` | `core/authorize` | `front/app/goal/components/GoalAgendaPanel.vue`, `front/app/goal/components/GoalCategoryManager.vue`, `front/app/goal/components/GoalProcessRunButton.vue`, `front/app/goal/navigation.ts`, `front/app/goal/pages/index.vue`, `front/app/goal/stores/goalCategoryStore.ts`, `front/app/goal/stores/goalStore.ts` |
| `app/goal` | `core/navigation` | `front/app/goal/navigation.ts`, `front/app/goal/pages/index.vue` |
| `app/goal` | `core/user` | `front/app/goal/pages/index.vue`, `front/app/goal/stores/goalStore.ts` |
| `app/goal` | `core/util` | `front/app/goal/components/GoalAgendaPanel.vue`, `front/app/goal/components/GoalCategoryManager.vue`, `front/app/goal/components/GoalOverview.vue`, `front/app/goal/components/GoalProcessRunButton.vue`, `front/app/goal/components/GoalRecurrenceEditor.vue`, `front/app/goal/pages/index.vue`, `front/app/goal/presentation.ts`, `front/app/goal/richContent.ts`, `front/app/goal/stores/goalCategoryStore.ts`, `front/app/goal/stores/goalStore.ts` |
| `app/goal` | `core/websocket` | `front/app/goal/stores/goalStore.ts` |
| `app/harnesses` | `core/api` | `front/app/harnesses/services/harnessService.ts` |
| `app/harnesses` | `core/authorize` | `front/app/harnesses/components/HarnessCatalogGrid.vue`, `front/app/harnesses/components/HarnessEditor.vue`, `front/app/harnesses/components/HarnessExecutionSettings.vue`, `front/app/harnesses/components/useHarnessProjection.ts`, `front/app/harnesses/stores/harnessCatalogueStore.ts` |
| `app/harnesses` | `core/params` | `front/app/harnesses/components/HarnessPipelineSettings.vue`, `front/app/harnesses/components/HarnessPreferences.vue`, `front/app/harnesses/components/WorkExecutionSettings.vue`, `front/app/harnesses/runtimeSettings.ts`, `front/app/harnesses/settings.ts` |
| `app/harnesses` | `core/util` | `front/app/harnesses/components/HarnessCatalogGrid.vue`, `front/app/harnesses/components/HarnessEditor.vue`, `front/app/harnesses/components/HarnessExecutionSettings.vue`, `front/app/harnesses/components/useHarnessProjection.ts`, `front/app/harnesses/settings.ts`, `front/app/harnesses/stores/harnessCatalogueStore.ts` |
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
| `app/index` | `core/authorize` | `front/app/index/components/AgentWorkspace.vue`, `front/app/index/components/DashboardLiveActivity.vue`, `front/app/index/components/HomeActionCenter.vue`, `front/app/index/components/HomeConnected.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/components/MainLayout.vue`, `front/app/index/navigation.ts`, `front/app/index/pages/agent.vue`, `front/app/index/pages/index.vue`, `front/app/index/pages/services.vue`, `front/app/index/pages/welcome.vue`, `front/app/index/pages/work.vue`, `front/app/index/stores/dashboardStore.ts` |
| `app/index` | `core/navigation` | `front/app/index/components/HomeActionCenter.vue`, `front/app/index/components/HomeConnected.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/components/MainLayout.vue`, `front/app/index/components/Sidebar.vue`, `front/app/index/navigation.ts`, `front/app/index/pages/agent.vue`, `front/app/index/pages/services.vue`, `front/app/index/pages/work.vue` |
| `app/index` | `core/settings` | `front/app/index/components/HomePublic.vue`, `front/app/index/components/MainLayout.vue`, `front/app/index/components/Sidebar.vue`, `front/app/index/components/SidebarFooter.vue`, `front/app/index/environmentPresentation.ts`, `front/app/index/navigation.ts`, `front/app/index/pages/about.vue`, `front/app/index/pages/graphic-reference.vue`, `front/app/index/pages/tool-inventory.vue`, `front/app/index/router.ts` |
| `app/index` | `core/team` | `front/app/index/components/AgentWorkspace.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/pages/agent.vue` |
| `app/index` | `core/user` | `front/app/index/components/HomeActionCenter.vue`, `front/app/index/components/HomePublic.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/components/MainLayout.vue`, `front/app/index/pages/index.vue`, `front/app/index/pages/welcome.vue`, `front/app/index/stores/dashboardStore.ts` |
| `app/index` | `core/util` | `front/app/index/components/AgentPreview.vue`, `front/app/index/components/AgentWorkspace.vue`, `front/app/index/components/DashboardAgentTable.vue`, `front/app/index/components/DashboardLiveActivity.vue`, `front/app/index/components/DashboardUsageChart.vue`, `front/app/index/components/HomeActionCenter.vue`, `front/app/index/components/HomeAgentProfile.vue`, `front/app/index/components/HomeConnected.vue`, `front/app/index/components/HomeUser.vue`, `front/app/index/environmentPresentation.ts`, `front/app/index/graphic-reference/GalleryDialogCard.vue`, `front/app/index/graphic-reference/GalleryForms.vue`, `front/app/index/graphic-reference/GalleryNavigation.vue`, `front/app/index/graphic-reference/GalleryPatterns.vue`, `front/app/index/index.ts`, `front/app/index/pages/about.vue`, `front/app/index/pages/agent.vue`, `front/app/index/pages/graphic-reference.vue`, `front/app/index/pages/license.vue`, `front/app/index/pages/services.vue`, `front/app/index/pages/work.vue`, `front/app/index/stores/dashboardStore.ts` |
| `app/index` | `core/websocket` | `front/app/index/components/DashboardLiveActivity.vue` |
| `app/lab` | `app/work` | `front/app/lab/pages/ai-evaluations.vue` |
| `app/lab` | `core/api` | `front/app/lab/components/LabComparisonDialog.vue`, `front/app/lab/components/LabHumanReviewDialog.vue`, `front/app/lab/components/LabSyntheticDatasetDialog.vue`, `front/app/lab/components/LabWorkbench.vue`, `front/app/lab/services/dispatcherEvaluationService.ts`, `front/app/lab/services/evaluationService.ts`, `front/app/lab/services/labWorkbenchService.ts`, `front/app/lab/services/mechanismEvaluationService.ts`, `front/app/lab/services/processCampaignService.ts`, `front/app/lab/stores/evaluationStore.ts` |
| `app/lab` | `core/authorize` | `front/app/lab/access.ts`, `front/app/lab/components/WorkLabCaptureMenu.vue`, `front/app/lab/pages/[section].vue`, `front/app/lab/pages/ai-evaluations.vue`, `front/app/lab/pages/index.vue`, `front/app/lab/pages/processes.vue` |
| `app/lab` | `core/navigation` | `front/app/lab/navigation.ts`, `front/app/lab/pages/ai-evaluations.vue`, `front/app/lab/pages/index.vue` |
| `app/lab` | `core/util` | `front/app/lab/components/LabCaptureConfirmation.vue`, `front/app/lab/components/LabComparisonDialog.vue`, `front/app/lab/components/LabCostComparison.vue`, `front/app/lab/components/LabDatasetCaptureDialog.vue`, `front/app/lab/components/LabHumanReviewDialog.vue`, `front/app/lab/components/LabResultsPanel.vue`, `front/app/lab/components/LabValueEditor.vue`, `front/app/lab/components/LabWorkbench.vue`, `front/app/lab/components/TopicMessageRangeImportDialog.vue`, `front/app/lab/pages/ai-evaluations.vue`, `front/app/lab/pages/index.vue`, `front/app/lab/pages/processes.vue`, `front/app/lab/stores/evaluationStore.ts`, `front/app/lab/textPresentation.ts` |
| `app/llm` | `app/agent` | `front/app/llm/components/LlmActivityPanel.vue`, `front/app/llm/components/LlmCall.vue`, `front/app/llm/components/LlmCallDetails.vue`, `front/app/llm/presentation.ts` |
| `app/llm` | `core/api` | `front/app/llm/components/ExternalClientConfigDialog.vue`, `front/app/llm/components/LlmActivityPanel.vue`, `front/app/llm/components/LlmCall.vue`, `front/app/llm/components/LlmCallStopButton.vue`, `front/app/llm/components/LlmCalls.vue`, `front/app/llm/components/ProviderQuotaPanel.vue`, `front/app/llm/pages/usage.vue`, `front/app/llm/services/budgetService.ts`, `front/app/llm/services/llmCallService.ts`, `front/app/llm/services/llmProfileService.ts`, `front/app/llm/services/llmProviderService.ts`, `front/app/llm/services/personalLlmService.ts`, `front/app/llm/services/profileCatalogService.ts`, `front/app/llm/stores/budgetStore.ts`, `front/app/llm/stores/catalogues.ts`, `front/app/llm/useLlmCallProgress.ts`, `front/app/llm/useLlmInvalidation.ts` |
| `app/llm` | `core/authorize` | `front/app/llm/components/ConfiguredLlmManager.vue`, `front/app/llm/components/CustomProviderDialog.vue`, `front/app/llm/components/ExternalClientConfigButton.vue`, `front/app/llm/components/LlmActivityPanel.vue`, `front/app/llm/components/LlmCall.vue`, `front/app/llm/components/LlmCallStopButton.vue`, `front/app/llm/components/LlmCalls.vue`, `front/app/llm/components/LlmUsageManager.vue`, `front/app/llm/components/ProviderConfigPanel.vue`, `front/app/llm/components/ProviderListPanel.vue`, `front/app/llm/components/ProviderModelsPanel.vue`, `front/app/llm/components/ProviderWorkspace.vue`, `front/app/llm/navigation.ts`, `front/app/llm/pages/index.vue`, `front/app/llm/stores/budgetStore.ts`, `front/app/llm/useCallPresentation.ts`, `front/app/llm/useLlmCallProgress.ts` |
| `app/llm` | `core/navigation` | `front/app/llm/navigation.ts`, `front/app/llm/pages/index.vue` |
| `app/llm` | `core/user` | `front/app/llm/components/PersonalLlmSettings.vue`, `front/app/llm/components/ProviderConfigPanel.vue`, `front/app/llm/pages/usage.vue`, `front/app/llm/stores/budgetStore.ts`, `front/app/llm/tokenAction.ts`, `front/app/llm/userTab.ts` |
| `app/llm` | `core/util` | `front/app/llm/components/BudgetCreditRequests.vue`, `front/app/llm/components/BudgetGauge.vue`, `front/app/llm/components/ChatGptConnectionCards.vue`, `front/app/llm/components/ConfiguredLlmManager.vue`, `front/app/llm/components/ExternalClientConfigDialog.vue`, `front/app/llm/components/LlmActivityPanel.vue`, `front/app/llm/components/LlmCall.vue`, `front/app/llm/components/LlmCallDetails.vue`, `front/app/llm/components/LlmCallStopButton.vue`, `front/app/llm/components/LlmCallWorkDetail.vue`, `front/app/llm/components/LlmCalls.vue`, `front/app/llm/components/LlmUsageManager.vue`, `front/app/llm/components/PersonalChatGptConnection.vue`, `front/app/llm/components/ProviderConfigPanel.vue`, `front/app/llm/components/ProviderDeviceDialog.vue`, `front/app/llm/components/ProviderModelsPanel.vue`, `front/app/llm/components/ProviderQuotaPanel.vue`, `front/app/llm/components/ProviderWorkspace.vue`, `front/app/llm/index.ts`, `front/app/llm/pages/index.vue`, `front/app/llm/pages/usage.vue`, `front/app/llm/stores/budgetStore.ts`, `front/app/llm/stores/catalogues.ts`, `front/app/llm/stores/llmProfileStore.ts`, `front/app/llm/stores/llmProviderStore.ts`, `front/app/llm/useCallPresentation.ts`, `front/app/llm/useEditorVoice.ts`, `front/app/llm/useLlmInvalidation.ts`, `front/app/llm/workColors.ts` |
| `app/llm` | `core/websocket` | `front/app/llm/components/LlmActivityPanel.vue`, `front/app/llm/components/LlmCalls.vue`, `front/app/llm/useLlmCallProgress.ts`, `front/app/llm/useLlmInvalidation.ts` |
| `app/memory` | `app/agent` | `front/app/memory/pages/contacts.vue`, `front/app/memory/pages/index.vue`, `front/app/memory/richContent.ts` |
| `app/memory` | `app/document` | `front/app/memory/components/MemoryAttachmentButton.vue`, `front/app/memory/components/MemoryContentPreviews.vue`, `front/app/memory/components/MemoryFileResources.vue`, `front/app/memory/components/MemoryGraphNodeDetail.vue`, `front/app/memory/components/MemoryGraphRelations.vue`, `front/app/memory/components/MemoryItemHistory.vue`, `front/app/memory/components/MemoryItemThumbnail.vue`, `front/app/memory/components/MemoryLinkDialog.vue`, `front/app/memory/pages/index.vue`, `front/app/memory/services/memoryService.ts`, `front/app/memory/stores/memoryStore.ts`, `front/app/memory/types.ts` |
| `app/memory` | `app/share` | `front/app/memory/types.ts` |
| `app/memory` | `core/api` | `front/app/memory/components/ContactCreateDialog.vue`, `front/app/memory/components/ContactEditDialog.vue`, `front/app/memory/components/MemoryGraph.vue`, `front/app/memory/components/MemoryItemDialog.vue`, `front/app/memory/pages/contacts.vue`, `front/app/memory/pages/index.vue`, `front/app/memory/services/contactService.ts`, `front/app/memory/services/memoryService.ts`, `front/app/memory/stores/memoryStore.ts` |
| `app/memory` | `core/authorize` | `front/app/memory/components/ContactSelect.vue`, `front/app/memory/components/MemoryDreamActions.vue`, `front/app/memory/components/MemoryItemDialog.vue`, `front/app/memory/navigation.ts`, `front/app/memory/pages/contacts.vue`, `front/app/memory/pages/index.vue`, `front/app/memory/useContactResource.ts` |
| `app/memory` | `core/navigation` | `front/app/memory/navigation.ts`, `front/app/memory/pages/contacts.vue`, `front/app/memory/pages/index.vue` |
| `app/memory` | `core/util` | `front/app/memory/components/ContactCreateDialog.vue`, `front/app/memory/components/ContactEditDialog.vue`, `front/app/memory/components/ContactResourceCard.vue`, `front/app/memory/components/ContactResourceDialog.vue`, `front/app/memory/components/ContactSelect.vue`, `front/app/memory/components/MemoryAttachmentButton.vue`, `front/app/memory/components/MemoryContentPreviews.vue`, `front/app/memory/components/MemoryFileResources.vue`, `front/app/memory/components/MemoryGraph.vue`, `front/app/memory/components/MemoryItemDialog.vue`, `front/app/memory/components/MemoryItemForm.vue`, `front/app/memory/components/MemoryItemHistory.vue`, `front/app/memory/components/MemoryItemThumbnail.vue`, `front/app/memory/pages/contacts.vue`, `front/app/memory/pages/index.vue`, `front/app/memory/richContent.ts`, `front/app/memory/services/memoryService.ts`, `front/app/memory/useContactResource.ts` |
| `app/memory` | `core/websocket` | `front/app/memory/components/MemoryGraph.vue`, `front/app/memory/components/MemoryItemDialog.vue`, `front/app/memory/stores/memoryStore.ts` |
| `app/onboarding` | `core/api` | `front/app/onboarding/components/FirstMission.vue`, `front/app/onboarding/services/firstMissionService.ts`, `front/app/onboarding/services/onboardingService.ts`, `front/app/onboarding/stores/onboardingStore.ts` |
| `app/onboarding` | `core/authorize` | `front/app/onboarding/components/FirstMission.vue`, `front/app/onboarding/setupAccess.ts` |
| `app/onboarding` | `core/params` | `front/app/onboarding/components/WelcomePage.vue` |
| `app/onboarding` | `core/user` | `front/app/onboarding/components/FirstMission.vue`, `front/app/onboarding/components/WelcomePage.vue` |
| `app/onboarding` | `core/util` | `front/app/onboarding/components/FirstMission.vue`, `front/app/onboarding/stores/onboardingStore.ts` |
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
| `app/project` | `app/file_share` | `front/app/project/components/TaskAttachment.vue`, `front/app/project/components/TaskDialog.vue` |
| `app/project` | `app/share` | `front/app/project/components/ProjectDialog.vue`, `front/app/project/components/TaskProperties.vue`, `front/app/project/detailTypes.ts`, `front/app/project/pages/index.vue`, `front/app/project/service.ts` |
| `app/project` | `app/topic` | `front/app/project/components/TaskTopics.vue`, `front/app/project/pages/index.vue` |
| `app/project` | `core/api` | `front/app/project/components/TaskDialog.vue`, `front/app/project/presentation.ts`, `front/app/project/projectSession.ts`, `front/app/project/service.ts`, `front/app/project/useProjectReader.ts` |
| `app/project` | `core/authorize` | `front/app/project/components/CategorySelect.vue`, `front/app/project/components/TaskAttachment.vue`, `front/app/project/components/TaskDialog.vue`, `front/app/project/components/TaskTopics.vue`, `front/app/project/navigation.ts`, `front/app/project/pages/index.vue`, `front/app/project/pages/projects.vue`, `front/app/project/pages/settings.vue`, `front/app/project/richContent.ts`, `front/app/project/useProjectReader.ts` |
| `app/project` | `core/navigation` | `front/app/project/navigation.ts`, `front/app/project/pages/index.vue`, `front/app/project/pages/projects.vue`, `front/app/project/pages/settings.vue` |
| `app/project` | `core/user` | `front/app/project/components/TaskActivity.vue`, `front/app/project/components/TaskProperties.vue`, `front/app/project/projectSession.ts` |
| `app/project` | `core/util` | `front/app/project/components/CategoryDialog.vue`, `front/app/project/components/CategorySelect.vue`, `front/app/project/components/Kanban.vue`, `front/app/project/components/ProjectCard.vue`, `front/app/project/components/ProjectCatalogEditor.vue`, `front/app/project/components/ProjectDialog.vue`, `front/app/project/components/ProjectResourceCard.vue`, `front/app/project/components/ProjectSelect.vue`, `front/app/project/components/TaskActivity.vue`, `front/app/project/components/TaskAttachment.vue`, `front/app/project/components/TaskChildren.vue`, `front/app/project/components/TaskDialog.vue`, `front/app/project/components/TaskLinks.vue`, `front/app/project/components/TaskProperties.vue`, `front/app/project/components/TaskTopics.vue`, `front/app/project/components/TaskTracking.vue`, `front/app/project/components/TaskWork.vue`, `front/app/project/components/TimeDialog.vue`, `front/app/project/interface.ts`, `front/app/project/pages/index.vue`, `front/app/project/pages/projects.vue`, `front/app/project/pages/settings.vue`, `front/app/project/richContent.ts`, `front/app/project/service.ts`, `front/app/project/useProjectReader.ts` |
| `app/project` | `core/websocket` | `front/app/project/useProjectReader.ts` |
| `app/services` | `app/agent` | `front/app/services/components/ServiceMcpDiagnosticDialog.vue` |
| `app/services` | `core/api` | `front/app/services/components/ServiceGlobalParameters.vue`, `front/app/services/components/ServiceImportDialog.vue`, `front/app/services/components/ServiceMcpDiagnosticDialog.vue`, `front/app/services/components/ServicesList.vue`, `front/app/services/services/serviceApi.ts`, `front/app/services/stores/serviceStore.ts` |
| `app/services` | `core/authorize` | `front/app/services/components/MatrixServiceSetup.vue`, `front/app/services/components/PromptServiceSelect.vue`, `front/app/services/components/ServiceCatalog.vue`, `front/app/services/components/ServiceGlobalParameters.vue`, `front/app/services/components/ServicesList.vue`, `front/app/services/components/TelegramServiceSetup.vue`, `front/app/services/components/ToolInventory.vue`, `front/app/services/navigation.ts` |
| `app/services` | `core/navigation` | `front/app/services/components/ServiceIcon.vue`, `front/app/services/components/ServiceIdentityIcon.vue`, `front/app/services/navigation.ts` |
| `app/services` | `core/util` | `front/app/services/components/ServiceCard.vue`, `front/app/services/components/ServiceConversationTools.vue`, `front/app/services/components/ServiceGlobalParameters.vue`, `front/app/services/components/ServiceImportDialog.vue`, `front/app/services/components/ServiceMcpDiagnosticDialog.vue`, `front/app/services/components/ServicesList.vue`, `front/app/services/components/ToolInventory.vue`, `front/app/services/components/ToolInventoryTable.vue`, `front/app/services/index.ts`, `front/app/services/settings.ts`, `front/app/services/stores/serviceStore.ts` |
| `app/share` | `core/util` | `front/app/share/components/OwnerAvatar.vue`, `front/app/share/components/OwnerSelect.vue`, `front/app/share/components/ResourceSharingPanel.vue`, `front/app/share/components/SharingPanel.vue`, `front/app/share/components/SharingRecipients.vue`, `front/app/share/ownerCache.ts`, `front/app/share/ownerGroups.ts`, `front/app/share/panel.ts` |
| `app/skill` | `app/agent` | `front/app/skill/components/PersonalSkillManager.vue`, `front/app/skill/components/SkillAuthorizationManager.vue`, `front/app/skill/components/SkillOwnershipDialog.vue`, `front/app/skill/stores/skillStore.ts` |
| `app/skill` | `core/api` | `front/app/skill/components/PersonalSkillManager.vue`, `front/app/skill/components/SkillOwnershipDialog.vue`, `front/app/skill/pages/index.vue`, `front/app/skill/services/skillService.ts`, `front/app/skill/stores/skillStore.ts` |
| `app/skill` | `core/authorize` | `front/app/skill/components/PersonalSkillManager.vue`, `front/app/skill/components/SkillAuthorizationManager.vue`, `front/app/skill/navigation.ts`, `front/app/skill/pages/index.vue` |
| `app/skill` | `core/navigation` | `front/app/skill/navigation.ts`, `front/app/skill/pages/index.vue` |
| `app/skill` | `core/util` | `front/app/skill/components/PersonalSkillManager.vue`, `front/app/skill/components/SkillAuthorizationManager.vue`, `front/app/skill/components/SkillPolicyToggle.vue`, `front/app/skill/components/SkillRowMenu.vue`, `front/app/skill/components/SkillViewerDialog.vue`, `front/app/skill/pages/index.vue`, `front/app/skill/stores/skillStore.ts` |
| `app/topic` | `core/api` | `front/app/topic/components/TopicBadge.vue`, `front/app/topic/components/TopicSelect.vue`, `front/app/topic/composables/useTopicRefs.ts`, `front/app/topic/services/topicService.ts` |
| `app/topic` | `core/authorize` | `front/app/topic/components/TopicBadge.vue`, `front/app/topic/components/TopicDetail.vue`, `front/app/topic/components/TopicSelect.vue`, `front/app/topic/navigation.ts`, `front/app/topic/pages/index.vue`, `front/app/topic/services/topicService.ts` |
| `app/topic` | `core/navigation` | `front/app/topic/components/TopicDetail.vue`, `front/app/topic/navigation.ts`, `front/app/topic/pages/index.vue` |
| `app/topic` | `core/util` | `front/app/topic/components/TopicDetail.vue`, `front/app/topic/components/TopicFormDialog.vue`, `front/app/topic/components/TopicParticipants.vue`, `front/app/topic/components/TopicPickerDialog.vue`, `front/app/topic/composables/useTopicRefs.ts`, `front/app/topic/index.ts`, `front/app/topic/pages/index.vue`, `front/app/topic/richContent.ts`, `front/app/topic/services/topicService.ts` |
| `app/voice` | `app/agent` | `front/app/voice/components/VoiceCallHistory.vue`, `front/app/voice/components/VoiceConversationDetail.vue` |
| `app/voice` | `app/lab` | `front/app/voice/components/VoiceConversationDetail.vue` |
| `app/voice` | `app/llm` | `front/app/voice/components/VoiceConversationDetail.vue`, `front/app/voice/services/voiceConversationService.ts`, `front/app/voice/types.ts` |
| `app/voice` | `app/topic` | `front/app/voice/components/VoiceCallHistory.vue`, `front/app/voice/components/VoiceConversationDetail.vue` |
| `app/voice` | `app/work` | `front/app/voice/components/VoiceConversationDetail.vue`, `front/app/voice/types.ts` |
| `app/voice` | `core/api` | `front/app/voice/services/voiceConversationService.ts` |
| `app/voice` | `core/authorize` | `front/app/voice/components/VoiceCallHistory.vue`, `front/app/voice/components/VoiceConversationDetail.vue` |
| `app/voice` | `core/util` | `front/app/voice/components/VoiceCallHistory.vue`, `front/app/voice/components/VoiceConversationDetail.vue`, `front/app/voice/index.ts`, `front/app/voice/richContent.ts` |
| `app/voice` | `core/websocket` | `front/app/voice/components/VoiceCallHistory.vue` |
| `app/work` | `app/agent` | `front/app/work/components/ActiveWorkItemsPanel.vue`, `front/app/work/components/ActiveWorkNode.vue`, `front/app/work/components/WorkDetail.vue`, `front/app/work/components/WorkFormDialog.vue`, `front/app/work/components/WorkRows.vue`, `front/app/work/services/workService.ts`, `front/app/work/stores/workStore.ts`, `front/app/work/types.ts` |
| `app/work` | `app/llm` | `front/app/work/activity.ts`, `front/app/work/components/ExecutionResult.vue`, `front/app/work/components/WorkStartupTiming.vue`, `front/app/work/useWorkActivity.ts` |
| `app/work` | `app/memory` | `front/app/work/components/ExecutionMemoryPanel.vue`, `front/app/work/components/MemoryItemCard.vue` |
| `app/work` | `app/topic` | `front/app/work/components/ActiveWorkItemsPanel.vue`, `front/app/work/components/ActiveWorkNode.vue`, `front/app/work/components/WorkDetail.vue` |
| `app/work` | `core/api` | `front/app/work/components/ExecutionResult.vue`, `front/app/work/components/WorkActivitySummary.vue`, `front/app/work/components/WorkBudget.vue`, `front/app/work/components/WorkCosts.vue`, `front/app/work/components/WorkDetail.vue`, `front/app/work/richContent.ts`, `front/app/work/services/workService.ts`, `front/app/work/useWorkActivity.ts` |
| `app/work` | `core/authorize` | `front/app/work/components/ExecutionResult.vue`, `front/app/work/components/WorkActivitySummary.vue`, `front/app/work/components/WorkDetail.vue`, `front/app/work/components/WorkFormDialog.vue`, `front/app/work/components/WorkRowMenu.vue`, `front/app/work/navigation.ts`, `front/app/work/useWorkActivity.ts` |
| `app/work` | `core/i18n` | `front/app/work/services/workService.ts`, `front/app/work/services/workStatusService.ts` |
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
| `core/authorize` | `core/api` | `front/core/authorize/catalogueAccess.ts`, `front/core/authorize/components/RoleManager.vue`, `front/core/authorize/services/authorize.service.ts`, `front/core/authorize/services/privilege.service.ts`, `front/core/authorize/stores/authorizeStore.ts` |
| `core/authorize` | `core/i18n` | `front/core/authorize/components/UserPreferencesMenu.vue`, `front/core/authorize/pages/profile.vue`, `front/core/authorize/presentation.ts` |
| `core/authorize` | `core/navigation` | `front/core/authorize/pages/profile.vue` |
| `core/authorize` | `core/theme` | `front/core/authorize/components/UserPreferencesMenu.vue`, `front/core/authorize/pages/profile.vue` |
| `core/authorize` | `core/user` | `front/core/authorize/components/UserPreferencesMenu.vue`, `front/core/authorize/pages/profile.vue`, `front/core/authorize/services/authorize.service.ts`, `front/core/authorize/stores/authorizeStore.ts`, `front/core/authorize/stores/privilegeStore.ts` |
| `core/authorize` | `core/util` | `front/core/authorize/catalogueAccess.ts`, `front/core/authorize/components/PrivilegeListManager.vue`, `front/core/authorize/components/RoleManager.vue`, `front/core/authorize/components/UserPreferencesMenu.vue`, `front/core/authorize/index.ts`, `front/core/authorize/pages/profile.vue`, `front/core/authorize/stores/authorizeCatalogueStore.ts`, `front/core/authorize/stores/privilegeStore.ts` |
| `core/main` | `app/index` | `front/core/main.ts` |
| `core/main` | `app/style` | `front/core/main.ts` |
| `core/main` | `core/App` | `front/core/main.ts` |
| `core/main` | `core/i18n` | `front/core/main.ts` |
| `core/navigation` | `core/authorize` | `front/core/navigation/composables/useNavigation.ts`, `front/core/navigation/index.ts` |
| `core/params` | `core/api` | `front/core/params/components/PreferencesSectionPage.vue`, `front/core/params/services/configurationService.ts`, `front/core/params/services/paramsService.ts`, `front/core/params/stores/paramsStore.ts`, `front/core/params/useSettingDraft.ts` |
| `core/params` | `core/authorize` | `front/core/params/components/BridgeSettingsPanel.vue`, `front/core/params/components/DreamSettingsPanel.vue`, `front/core/params/components/LogCleanupPanel.vue`, `front/core/params/components/MessagingSettingsPanel.vue`, `front/core/params/components/PreferencesSectionPage.vue`, `front/core/params/components/PromptSettingEditor.vue`, `front/core/params/components/SettingFieldControl.vue`, `front/core/params/components/SettingsFields.vue` |
| `core/params` | `core/navigation` | `front/core/params/components/PreferencesMenuGrid.vue`, `front/core/params/components/PreferencesSectionPage.vue`, `front/core/params/navigation.ts`, `front/core/params/pages/index.vue` |
| `core/params` | `core/util` | `front/core/params/components/MessagingSettingsPanel.vue`, `front/core/params/components/PreferencesMenuGrid.vue`, `front/core/params/components/PreferencesSectionPage.vue`, `front/core/params/components/PromptSettingEditor.vue`, `front/core/params/components/SettingFieldControl.vue`, `front/core/params/pages/index.vue`, `front/core/params/settingsTypes.ts`, `front/core/params/stores/paramsStore.ts` |
| `core/team` | `core/api` | `front/core/team/components/TeamEditor.vue`, `front/core/team/services/teamService.ts` |
| `core/team` | `core/authorize` | `front/core/team/components/TeamEditor.vue`, `front/core/team/components/TeamManager.vue`, `front/core/team/components/TeamMembersDialog.vue`, `front/core/team/stores/teamStore.ts` |
| `core/team` | `core/user` | `front/core/team/components/TeamEditor.vue`, `front/core/team/components/TeamHumanSummary.vue`, `front/core/team/userTeams.ts` |
| `core/team` | `core/util` | `front/core/team/components/TeamEditor.vue`, `front/core/team/components/TeamManager.vue`, `front/core/team/components/TeamMembersDialog.vue`, `front/core/team/contributions.ts`, `front/core/team/services/teamService.ts`, `front/core/team/stores/teamStore.ts` |
| `core/user` | `core/api` | `front/core/user/components/UserManager.vue`, `front/core/user/pages/invitation.vue`, `front/core/user/services/authService.ts`, `front/core/user/services/helpService.ts`, `front/core/user/services/tokenService.ts`, `front/core/user/stores/authStore.ts`, `front/core/user/stores/helpStore.ts` |
| `core/user` | `core/authorize` | `front/core/user/access.ts`, `front/core/user/components/UserAdminAccess.vue`, `front/core/user/components/UserAdminForm.vue`, `front/core/user/components/UserManager.vue`, `front/core/user/components/UserMenu.vue`, `front/core/user/navigation.ts`, `front/core/user/pages/users.vue` |
| `core/user` | `core/i18n` | `front/core/user/stores/authStore.ts`, `front/core/user/stores/tokenStore.ts` |
| `core/user` | `core/navigation` | `front/core/user/navigation.ts`, `front/core/user/pages/tokens.vue`, `front/core/user/pages/users.vue` |
| `core/user` | `core/settings` | `front/core/user/pages/login.vue`, `front/core/user/pages/register.vue` |
| `core/user` | `core/util` | `front/core/user/components/AccountDeletionCard.vue`, `front/core/user/components/UserAdminAccess.vue`, `front/core/user/components/UserAdminForm.vue`, `front/core/user/components/UserAvatar.vue`, `front/core/user/components/UserManager.vue`, `front/core/user/components/UserMenu.vue`, `front/core/user/contextHelp.ts`, `front/core/user/index.ts`, `front/core/user/pages/tokens.vue`, `front/core/user/pages/users.vue`, `front/core/user/services/authService.ts`, `front/core/user/signedInAvatar.ts`, `front/core/user/stores/tokenStore.ts` |
| `core/util` | `core/api` | `front/core/util/components/ActionContextMenu.vue`, `front/core/util/components/RenameFileButton.vue`, `front/core/util/components/ResourceAttachments.vue`, `front/core/util/pageSnapshot.ts`, `front/core/util/sessionResources.ts`, `front/core/util/sessionStore.ts` |
| `core/websocket` | `core/api` | `front/core/websocket.ts` |

## Métriques de couplage des domaines backend

> Ces métriques portent sur les arêtes entre modules `app.*` et `bridge.*`.
> Le manifeste et la baseline d’architecture déterminent les régressions admises.

### Fan-out

| Module | Nombre | Dépendances |
|---|---:|---|
| `app.llm` | 46 | `app.agent`, `app.browser`, `app.chat`, `app.contact`, `app.conversation`, `app.dream`, `app.file_share`, `app.goal`, `app.harness`, `app.harnesses`, `app.image`, `app.incident`, `app.lab`, `app.mcp`, `app.memory`, `app.messenger`, `app.plugin`, `app.process`, `app.realtime`, `app.services`, `app.signals`, `app.skill`, `app.work`, `bridge.anthropic`, `bridge.azure_speech`, `bridge.cerebras`, `bridge.cohere`, `bridge.deepseek`, `bridge.elevenlabs`, `bridge.fireworks`, `bridge.google`, `bridge.groq`, `bridge.huggingface`, `bridge.mail`, `bridge.mammouth`, `bridge.mistral`, `bridge.models_dev`, `bridge.nvidia`, `bridge.ollama`, `bridge.openai`, `bridge.openrouter`, `bridge.perplexity`, `bridge.sunoapi`, `bridge.systemone`, `bridge.together`, `bridge.xai` |
| `app.services` | 29 | `app.agent`, `app.browser`, `app.calendar`, `app.chat`, `app.connection`, `app.console`, `app.conversation`, `app.dispatch`, `app.document`, `app.file_share`, `app.goal`, `app.harness`, `app.harnesses`, `app.image`, `app.incident`, `app.lab`, `app.llm`, `app.mcp`, `app.memory`, `app.messenger`, `app.multimedia`, `app.plugin`, `app.process`, `app.signals`, `app.skill`, `app.topic`, `app.voice`, `app.work`, `bridge.mail` |
| `app.file_share` | 28 | `app.agent`, `app.audio`, `app.browser`, `app.calendar`, `app.code`, `app.connection`, `app.console`, `app.conversation`, `app.document`, `app.documentation`, `app.dream`, `app.goal`, `app.harness`, `app.image`, `app.llm`, `app.memory`, `app.messenger`, `app.plugin`, `app.process`, `app.services`, `app.signals`, `app.topic`, `app.work`, `bridge.affine`, `bridge.file_locator`, `bridge.mail`, `bridge.nextcloud`, `bridge.samba` |
| `app.mcp` | 26 | `app.agent`, `app.browser`, `app.calendar`, `app.chat`, `app.code`, `app.connection`, `app.console`, `app.conversation`, `app.document`, `app.documentation`, `app.file_share`, `app.goal`, `app.harness`, `app.lab`, `app.llm`, `app.memory`, `app.messenger`, `app.multimedia`, `app.process`, `app.services`, `app.signals`, `app.skill`, `app.topic`, `app.voice`, `app.work`, `bridge.mail` |
| `app.conversation` | 22 | `app.agent`, `app.contact`, `app.dispatch`, `app.document`, `app.dream`, `app.file_share`, `app.goal`, `app.harness`, `app.harnesses`, `app.incident`, `app.llm`, `app.mcp`, `app.memory`, `app.messenger`, `app.process`, `app.services`, `app.signals`, `app.work`, `bridge.mail`, `bridge.nextcloud`, `bridge.openai_messages`, `bridge.telegram` |
| `app.work` | 21 | `app.agent`, `app.connection`, `app.contact`, `app.conversation`, `app.dispatch`, `app.dream`, `app.goal`, `app.harness`, `app.harnesses`, `app.incident`, `app.llm`, `app.mcp`, `app.messenger`, `app.process`, `app.project`, `app.realtime`, `app.services`, `app.signals`, `app.skill`, `app.topic`, `bridge.openai_messages` |
| `app.chat` | 18 | `app.agent`, `app.code`, `app.conversation`, `app.dispatch`, `app.document`, `app.file_share`, `app.goal`, `app.harness`, `app.harnesses`, `app.messenger`, `app.process`, `app.services`, `app.signals`, `app.topic`, `app.voice`, `app.work`, `bridge.mail`, `bridge.openai` |
| `app.lab` | 17 | `app.agent`, `app.connection`, `app.conversation`, `app.dispatch`, `app.document`, `app.harness`, `app.llm`, `app.memory`, `app.messenger`, `app.process`, `app.realtime`, `app.services`, `app.signals`, `app.skill`, `app.topic`, `app.voice`, `app.work` |
| `app.agent` | 16 | `app.connection`, `app.console`, `app.dispatch`, `app.document`, `app.file_share`, `app.harness`, `app.harnesses`, `app.image`, `app.llm`, `app.memory`, `app.process`, `app.services`, `app.share`, `app.signals`, `app.skill`, `bridge.openai` |
| `app.messenger` | 16 | `app.agent`, `app.connection`, `app.contact`, `app.dispatch`, `app.document`, `app.file_share`, `app.harness`, `app.process`, `app.signals`, `app.work`, `bridge.mail`, `bridge.matrix`, `bridge.nextcloud`, `bridge.one_bot`, `bridge.telegram`, `bridge.whatsapp` |
| `app.document` | 15 | `app.agent`, `app.audio`, `app.browser`, `app.connection`, `app.conversation`, `app.file_share`, `app.goal`, `app.harness`, `app.image`, `app.memory`, `app.plugin`, `app.process`, `app.services`, `app.share`, `app.signals` |
| `app.process` | 15 | `app.agent`, `app.calendar`, `app.conversation`, `app.document`, `app.file_share`, `app.goal`, `app.harness`, `app.llm`, `app.mcp`, `app.messenger`, `app.services`, `app.share`, `app.signals`, `app.work`, `bridge.n8n` |
| `app.memory` | 14 | `app.agent`, `app.contact`, `app.conversation`, `app.document`, `app.documentation`, `app.file_share`, `app.goal`, `app.llm`, `app.messenger`, `app.process`, `app.services`, `app.signals`, `app.topic`, `app.work` |
| `app.multimedia` | 14 | `app.agent`, `app.audio`, `app.connection`, `app.file_share`, `app.harness`, `app.image`, `app.llm`, `app.mcp`, `app.services`, `app.signals`, `app.work`, `bridge.elevenlabs`, `bridge.openrouter`, `bridge.sunoapi` |
| `app.image` | 13 | `app.agent`, `app.audio`, `app.file_share`, `app.harness`, `app.llm`, `app.services`, `app.work`, `bridge.fireworks`, `bridge.google`, `bridge.huggingface`, `bridge.mammouth`, `bridge.openai`, `bridge.openrouter` |
| `app.goal` | 12 | `app.agent`, `app.contact`, `app.document`, `app.harness`, `app.llm`, `app.memory`, `app.messenger`, `app.process`, `app.services`, `app.signals`, `app.skill`, `app.work` |
| `app.dream` | 11 | `app.agent`, `app.browser`, `app.contact`, `app.conversation`, `app.document`, `app.file_share`, `app.llm`, `app.memory`, `app.signals`, `app.topic`, `bridge.mail` |
| `app.connection` | 10 | `app.agent`, `app.calendar`, `app.console`, `app.contact`, `app.file_share`, `app.llm`, `app.messenger`, `app.services`, `bridge.calendar`, `bridge.mail` |
| `app.voice` | 10 | `app.agent`, `app.chat`, `app.harness`, `app.llm`, `app.messenger`, `app.signals`, `app.topic`, `bridge.matrix`, `bridge.nextcloud`, `bridge.openai` |
| `app.calendar` | 9 | `app.agent`, `app.connection`, `app.contact`, `app.memory`, `app.process`, `app.services`, `app.signals`, `app.work`, `bridge.calendar` |
| `app.contact` | 8 | `app.agent`, `app.connection`, `app.conversation`, `app.harness`, `app.memory`, `app.services`, `app.work`, `bridge.calendar` |
| `bridge.mail` | 8 | `app.connection`, `app.contact`, `app.document`, `app.messenger`, `app.process`, `app.services`, `app.signals`, `app.work` |
| `app.topic` | 6 | `app.conversation`, `app.document`, `app.harness`, `app.memory`, `app.messenger`, `app.work` |
| `app.harnesses` | 5 | `app.agent`, `app.llm`, `app.mcp`, `app.work`, `bridge.openai_messages` |
| `app.project` | 5 | `app.agent`, `app.dream`, `app.file_share`, `app.harness`, `app.services` |
| `app.code` | 4 | `app.console`, `app.conversation`, `app.harness`, `app.signals` |
| `app.skill` | 4 | `app.agent`, `app.connection`, `app.services`, `app.work` |
| `bridge.claude_agent` | 4 | `app.conversation`, `app.harness`, `app.llm`, `app.services` |
| `app.browser` | 3 | `app.connection`, `app.file_share`, `app.work` |
| `app.signals` | 3 | `app.dream`, `app.memory`, `app.realtime` |
| `bridge.nextcloud` | 3 | `app.messenger`, `app.signals`, `bridge.file_locator` |
| `bridge.one_bot` | 3 | `app.conversation`, `app.messenger`, `app.signals` |
| `bridge.openai` | 3 | `app.image`, `app.llm`, `app.voice` |
| `bridge.openrouter` | 3 | `app.image`, `app.llm`, `app.multimedia` |
| `bridge.whatsapp` | 3 | `app.connection`, `app.messenger`, `app.services` |
| `app.console` | 2 | `app.connection`, `app.llm` |
| `app.dataset` | 2 | `app.document`, `app.share` |
| `bridge.elevenlabs` | 2 | `app.llm`, `app.multimedia` |
| `bridge.fireworks` | 2 | `app.image`, `app.llm` |
| `bridge.google` | 2 | `app.image`, `app.llm` |
| `bridge.huggingface` | 2 | `app.image`, `app.llm` |
| `bridge.mammouth` | 2 | `app.image`, `app.llm` |
| `bridge.matrix` | 2 | `app.messenger`, `app.voice` |
| `bridge.sunoapi` | 2 | `app.llm`, `app.multimedia` |
| `bridge.telegram` | 2 | `app.connection`, `app.messenger` |
| `app.harness` | 1 | `bridge.claude_agent` |
| `app.incident` | 1 | `app.harness` |
| `app.plugin` | 1 | `app.services` |
| `app.realtime` | 1 | `app.llm` |
| `bridge.anthropic` | 1 | `app.llm` |
| `bridge.azure_speech` | 1 | `app.llm` |
| `bridge.calendar` | 1 | `app.calendar` |
| `bridge.cerebras` | 1 | `app.llm` |
| `bridge.cohere` | 1 | `app.llm` |
| `bridge.deepseek` | 1 | `app.llm` |
| `bridge.groq` | 1 | `app.llm` |
| `bridge.mistral` | 1 | `app.llm` |
| `bridge.models_dev` | 1 | `app.llm` |
| `bridge.n8n` | 1 | `app.process` |
| `bridge.nvidia` | 1 | `app.llm` |
| `bridge.openai_messages` | 1 | `app.harness` |
| `bridge.perplexity` | 1 | `app.llm` |
| `bridge.samba` | 1 | `bridge.file_locator` |
| `bridge.systemone` | 1 | `app.harness` |
| `bridge.together` | 1 | `app.llm` |
| `bridge.xai` | 1 | `app.llm` |

### Fan-in

| Module | Nombre | Dépendants |
|---|---:|---|
| `app.llm` | 39 | `app.agent`, `app.connection`, `app.console`, `app.conversation`, `app.dream`, `app.file_share`, `app.goal`, `app.harnesses`, `app.image`, `app.lab`, `app.mcp`, `app.memory`, `app.multimedia`, `app.process`, `app.realtime`, `app.services`, `app.voice`, `app.work`, `bridge.anthropic`, `bridge.azure_speech`, `bridge.cerebras`, `bridge.claude_agent`, `bridge.cohere`, `bridge.deepseek`, `bridge.elevenlabs`, `bridge.fireworks`, `bridge.google`, `bridge.groq`, `bridge.huggingface`, `bridge.mammouth`, `bridge.mistral`, `bridge.models_dev`, `bridge.nvidia`, `bridge.openai`, `bridge.openrouter`, `bridge.perplexity`, `bridge.sunoapi`, `bridge.together`, `bridge.xai` |
| `app.harness` | 24 | `app.agent`, `app.chat`, `app.code`, `app.contact`, `app.conversation`, `app.document`, `app.file_share`, `app.goal`, `app.image`, `app.incident`, `app.lab`, `app.llm`, `app.mcp`, `app.messenger`, `app.multimedia`, `app.process`, `app.project`, `app.services`, `app.topic`, `app.voice`, `app.work`, `bridge.claude_agent`, `bridge.openai_messages`, `bridge.systemone` |
| `app.agent` | 23 | `app.calendar`, `app.chat`, `app.connection`, `app.contact`, `app.conversation`, `app.document`, `app.dream`, `app.file_share`, `app.goal`, `app.harnesses`, `app.image`, `app.lab`, `app.llm`, `app.mcp`, `app.memory`, `app.messenger`, `app.multimedia`, `app.process`, `app.project`, `app.services`, `app.skill`, `app.voice`, `app.work` |
| `app.services` | 23 | `app.agent`, `app.calendar`, `app.chat`, `app.connection`, `app.contact`, `app.conversation`, `app.document`, `app.file_share`, `app.goal`, `app.image`, `app.lab`, `app.llm`, `app.mcp`, `app.memory`, `app.multimedia`, `app.plugin`, `app.process`, `app.project`, `app.skill`, `app.work`, `bridge.claude_agent`, `bridge.mail`, `bridge.whatsapp` |
| `app.signals` | 22 | `app.agent`, `app.calendar`, `app.chat`, `app.code`, `app.conversation`, `app.document`, `app.dream`, `app.file_share`, `app.goal`, `app.lab`, `app.llm`, `app.mcp`, `app.memory`, `app.messenger`, `app.multimedia`, `app.process`, `app.services`, `app.voice`, `app.work`, `bridge.mail`, `bridge.nextcloud`, `bridge.one_bot` |
| `app.messenger` | 20 | `app.chat`, `app.connection`, `app.conversation`, `app.file_share`, `app.goal`, `app.lab`, `app.llm`, `app.mcp`, `app.memory`, `app.process`, `app.services`, `app.topic`, `app.voice`, `app.work`, `bridge.mail`, `bridge.matrix`, `bridge.nextcloud`, `bridge.one_bot`, `bridge.telegram`, `bridge.whatsapp` |
| `app.work` | 20 | `app.browser`, `app.calendar`, `app.chat`, `app.contact`, `app.conversation`, `app.file_share`, `app.goal`, `app.harnesses`, `app.image`, `app.lab`, `app.llm`, `app.mcp`, `app.memory`, `app.messenger`, `app.multimedia`, `app.process`, `app.services`, `app.skill`, `app.topic`, `bridge.mail` |
| `app.connection` | 17 | `app.agent`, `app.browser`, `app.calendar`, `app.console`, `app.contact`, `app.document`, `app.file_share`, `app.lab`, `app.mcp`, `app.messenger`, `app.multimedia`, `app.services`, `app.skill`, `app.work`, `bridge.mail`, `bridge.telegram`, `bridge.whatsapp` |
| `app.conversation` | 16 | `app.chat`, `app.code`, `app.contact`, `app.document`, `app.dream`, `app.file_share`, `app.lab`, `app.llm`, `app.mcp`, `app.memory`, `app.process`, `app.services`, `app.topic`, `app.work`, `bridge.claude_agent`, `bridge.one_bot` |
| `app.file_share` | 16 | `app.agent`, `app.browser`, `app.chat`, `app.connection`, `app.conversation`, `app.document`, `app.dream`, `app.image`, `app.llm`, `app.mcp`, `app.memory`, `app.messenger`, `app.multimedia`, `app.process`, `app.project`, `app.services` |
| `app.process` | 16 | `app.agent`, `app.calendar`, `app.chat`, `app.conversation`, `app.document`, `app.file_share`, `app.goal`, `app.lab`, `app.llm`, `app.mcp`, `app.memory`, `app.messenger`, `app.services`, `app.work`, `bridge.mail`, `bridge.n8n` |
| `app.document` | 15 | `app.agent`, `app.chat`, `app.conversation`, `app.dataset`, `app.dream`, `app.file_share`, `app.goal`, `app.lab`, `app.mcp`, `app.memory`, `app.messenger`, `app.process`, `app.services`, `app.topic`, `bridge.mail` |
| `app.memory` | 14 | `app.agent`, `app.calendar`, `app.contact`, `app.conversation`, `app.document`, `app.dream`, `app.file_share`, `app.goal`, `app.lab`, `app.llm`, `app.mcp`, `app.services`, `app.signals`, `app.topic` |
| `app.image` | 12 | `app.agent`, `app.document`, `app.file_share`, `app.llm`, `app.multimedia`, `app.services`, `bridge.fireworks`, `bridge.google`, `bridge.huggingface`, `bridge.mammouth`, `bridge.openai`, `bridge.openrouter` |
| `app.contact` | 10 | `app.calendar`, `app.connection`, `app.conversation`, `app.dream`, `app.goal`, `app.llm`, `app.memory`, `app.messenger`, `app.work`, `bridge.mail` |
| `app.goal` | 10 | `app.chat`, `app.conversation`, `app.document`, `app.file_share`, `app.llm`, `app.mcp`, `app.memory`, `app.process`, `app.services`, `app.work` |
| `app.topic` | 9 | `app.chat`, `app.dream`, `app.file_share`, `app.lab`, `app.mcp`, `app.memory`, `app.services`, `app.voice`, `app.work` |
| `bridge.mail` | 9 | `app.chat`, `app.connection`, `app.conversation`, `app.dream`, `app.file_share`, `app.llm`, `app.mcp`, `app.messenger`, `app.services` |
| `app.dispatch` | 7 | `app.agent`, `app.chat`, `app.conversation`, `app.lab`, `app.messenger`, `app.services`, `app.work` |
| `app.mcp` | 7 | `app.conversation`, `app.harnesses`, `app.llm`, `app.multimedia`, `app.process`, `app.services`, `app.work` |
| `app.skill` | 7 | `app.agent`, `app.goal`, `app.lab`, `app.llm`, `app.mcp`, `app.services`, `app.work` |
| `app.browser` | 6 | `app.document`, `app.dream`, `app.file_share`, `app.llm`, `app.mcp`, `app.services` |
| `app.calendar` | 6 | `app.connection`, `app.file_share`, `app.mcp`, `app.process`, `app.services`, `bridge.calendar` |
| `app.console` | 6 | `app.agent`, `app.code`, `app.connection`, `app.file_share`, `app.mcp`, `app.services` |
| `app.dream` | 6 | `app.conversation`, `app.file_share`, `app.llm`, `app.project`, `app.signals`, `app.work` |
| `app.harnesses` | 6 | `app.agent`, `app.chat`, `app.conversation`, `app.llm`, `app.services`, `app.work` |
| `app.voice` | 6 | `app.chat`, `app.lab`, `app.mcp`, `app.services`, `bridge.matrix`, `bridge.openai` |
| `app.multimedia` | 5 | `app.mcp`, `app.services`, `bridge.elevenlabs`, `bridge.openrouter`, `bridge.sunoapi` |
| `bridge.openai` | 5 | `app.agent`, `app.chat`, `app.image`, `app.llm`, `app.voice` |
| `app.audio` | 4 | `app.document`, `app.file_share`, `app.image`, `app.multimedia` |
| `app.chat` | 4 | `app.llm`, `app.mcp`, `app.services`, `app.voice` |
| `app.incident` | 4 | `app.conversation`, `app.llm`, `app.services`, `app.work` |
| `app.plugin` | 4 | `app.document`, `app.file_share`, `app.llm`, `app.services` |
| `app.realtime` | 4 | `app.lab`, `app.llm`, `app.signals`, `app.work` |
| `app.share` | 4 | `app.agent`, `app.dataset`, `app.document`, `app.process` |
| `bridge.nextcloud` | 4 | `app.conversation`, `app.file_share`, `app.messenger`, `app.voice` |
| `app.code` | 3 | `app.chat`, `app.file_share`, `app.mcp` |
| `app.documentation` | 3 | `app.file_share`, `app.mcp`, `app.memory` |
| `app.lab` | 3 | `app.llm`, `app.mcp`, `app.services` |
| `bridge.calendar` | 3 | `app.calendar`, `app.connection`, `app.contact` |
| `bridge.file_locator` | 3 | `app.file_share`, `bridge.nextcloud`, `bridge.samba` |
| `bridge.openai_messages` | 3 | `app.conversation`, `app.harnesses`, `app.work` |
| `bridge.openrouter` | 3 | `app.image`, `app.llm`, `app.multimedia` |
| `bridge.elevenlabs` | 2 | `app.llm`, `app.multimedia` |
| `bridge.fireworks` | 2 | `app.image`, `app.llm` |
| `bridge.google` | 2 | `app.image`, `app.llm` |
| `bridge.huggingface` | 2 | `app.image`, `app.llm` |
| `bridge.mammouth` | 2 | `app.image`, `app.llm` |
| `bridge.matrix` | 2 | `app.messenger`, `app.voice` |
| `bridge.sunoapi` | 2 | `app.llm`, `app.multimedia` |
| `bridge.telegram` | 2 | `app.conversation`, `app.messenger` |
| `app.project` | 1 | `app.work` |
| `bridge.affine` | 1 | `app.file_share` |
| `bridge.anthropic` | 1 | `app.llm` |
| `bridge.azure_speech` | 1 | `app.llm` |
| `bridge.cerebras` | 1 | `app.llm` |
| `bridge.claude_agent` | 1 | `app.harness` |
| `bridge.cohere` | 1 | `app.llm` |
| `bridge.deepseek` | 1 | `app.llm` |
| `bridge.groq` | 1 | `app.llm` |
| `bridge.mistral` | 1 | `app.llm` |
| `bridge.models_dev` | 1 | `app.llm` |
| `bridge.n8n` | 1 | `app.process` |
| `bridge.nvidia` | 1 | `app.llm` |
| `bridge.ollama` | 1 | `app.llm` |
| `bridge.one_bot` | 1 | `app.messenger` |
| `bridge.perplexity` | 1 | `app.llm` |
| `bridge.samba` | 1 | `app.file_share` |
| `bridge.systemone` | 1 | `app.llm` |
| `bridge.together` | 1 | `app.llm` |
| `bridge.whatsapp` | 1 | `app.messenger` |
| `bridge.xai` | 1 | `app.llm` |

### Cycles directs

- `app.agent` ↔ `app.connection`
- `app.agent` ↔ `app.document`
- `app.agent` ↔ `app.file_share`
- `app.agent` ↔ `app.harnesses`
- `app.agent` ↔ `app.image`
- `app.agent` ↔ `app.llm`
- `app.agent` ↔ `app.memory`
- `app.agent` ↔ `app.process`
- `app.agent` ↔ `app.services`
- `app.agent` ↔ `app.skill`
- `app.browser` ↔ `app.file_share`
- `app.calendar` ↔ `app.connection`
- `app.calendar` ↔ `app.process`
- `app.calendar` ↔ `app.services`
- `app.calendar` ↔ `bridge.calendar`
- `app.chat` ↔ `app.services`
- `app.chat` ↔ `app.voice`
- `app.connection` ↔ `app.console`
- `app.connection` ↔ `app.contact`
- `app.connection` ↔ `app.file_share`
- `app.connection` ↔ `app.messenger`
- `app.connection` ↔ `app.services`
- `app.connection` ↔ `bridge.mail`
- `app.contact` ↔ `app.conversation`
- `app.contact` ↔ `app.memory`
- `app.contact` ↔ `app.work`
- `app.conversation` ↔ `app.document`
- `app.conversation` ↔ `app.dream`
- `app.conversation` ↔ `app.file_share`
- `app.conversation` ↔ `app.llm`
- `app.conversation` ↔ `app.mcp`
- `app.conversation` ↔ `app.memory`
- `app.conversation` ↔ `app.process`
- `app.conversation` ↔ `app.services`
- `app.conversation` ↔ `app.work`
- `app.document` ↔ `app.file_share`
- `app.document` ↔ `app.goal`
- `app.document` ↔ `app.memory`
- `app.document` ↔ `app.process`
- `app.document` ↔ `app.services`
- `app.dream` ↔ `app.file_share`
- `app.dream` ↔ `app.llm`
- `app.dream` ↔ `app.signals`
- `app.file_share` ↔ `app.image`
- `app.file_share` ↔ `app.llm`
- `app.file_share` ↔ `app.memory`
- `app.file_share` ↔ `app.messenger`
- `app.file_share` ↔ `app.process`
- `app.file_share` ↔ `app.services`
- `app.goal` ↔ `app.llm`
- `app.goal` ↔ `app.memory`
- `app.goal` ↔ `app.process`
- `app.goal` ↔ `app.services`
- `app.goal` ↔ `app.work`
- `app.harness` ↔ `bridge.claude_agent`
- `app.harnesses` ↔ `app.llm`
- `app.harnesses` ↔ `app.work`
- `app.image` ↔ `app.llm`
- `app.image` ↔ `app.services`
- `app.image` ↔ `bridge.fireworks`
- `app.image` ↔ `bridge.google`
- `app.image` ↔ `bridge.huggingface`
- `app.image` ↔ `bridge.mammouth`
- `app.image` ↔ `bridge.openai`
- `app.image` ↔ `bridge.openrouter`
- `app.lab` ↔ `app.llm`
- `app.lab` ↔ `app.services`
- `app.llm` ↔ `app.mcp`
- `app.llm` ↔ `app.memory`
- `app.llm` ↔ `app.process`
- `app.llm` ↔ `app.realtime`
- `app.llm` ↔ `app.services`
- `app.llm` ↔ `app.work`
- `app.llm` ↔ `bridge.anthropic`
- `app.llm` ↔ `bridge.azure_speech`
- `app.llm` ↔ `bridge.cerebras`
- `app.llm` ↔ `bridge.cohere`
- `app.llm` ↔ `bridge.deepseek`
- `app.llm` ↔ `bridge.elevenlabs`
- `app.llm` ↔ `bridge.fireworks`
- `app.llm` ↔ `bridge.google`
- `app.llm` ↔ `bridge.groq`
- `app.llm` ↔ `bridge.huggingface`
- `app.llm` ↔ `bridge.mammouth`
- `app.llm` ↔ `bridge.mistral`
- `app.llm` ↔ `bridge.models_dev`
- `app.llm` ↔ `bridge.nvidia`
- `app.llm` ↔ `bridge.openai`
- `app.llm` ↔ `bridge.openrouter`
- `app.llm` ↔ `bridge.perplexity`
- `app.llm` ↔ `bridge.sunoapi`
- `app.llm` ↔ `bridge.together`
- `app.llm` ↔ `bridge.xai`
- `app.mcp` ↔ `app.multimedia`
- `app.mcp` ↔ `app.process`
- `app.mcp` ↔ `app.services`
- `app.mcp` ↔ `app.work`
- `app.memory` ↔ `app.services`
- `app.memory` ↔ `app.signals`
- `app.memory` ↔ `app.topic`
- `app.messenger` ↔ `app.process`
- `app.messenger` ↔ `app.work`
- `app.messenger` ↔ `bridge.mail`
- `app.messenger` ↔ `bridge.matrix`
- `app.messenger` ↔ `bridge.nextcloud`
- `app.messenger` ↔ `bridge.one_bot`
- `app.messenger` ↔ `bridge.telegram`
- `app.messenger` ↔ `bridge.whatsapp`
- `app.multimedia` ↔ `app.services`
- `app.multimedia` ↔ `bridge.elevenlabs`
- `app.multimedia` ↔ `bridge.openrouter`
- `app.multimedia` ↔ `bridge.sunoapi`
- `app.plugin` ↔ `app.services`
- `app.process` ↔ `app.services`
- `app.process` ↔ `app.work`
- `app.process` ↔ `bridge.n8n`
- `app.services` ↔ `app.skill`
- `app.services` ↔ `app.work`
- `app.services` ↔ `bridge.mail`
- `app.skill` ↔ `app.work`
- `app.topic` ↔ `app.work`
- `app.voice` ↔ `bridge.matrix`
- `app.voice` ↔ `bridge.openai`

### Composantes fortement connexes

- `app.agent`, `app.browser`, `app.calendar`, `app.chat`, `app.code`, `app.connection`, `app.console`, `app.contact`, `app.conversation`, `app.document`, `app.dream`, `app.file_share`, `app.goal`, `app.harness`, `app.harnesses`, `app.image`, `app.incident`, `app.lab`, `app.llm`, `app.mcp`, `app.memory`, `app.messenger`, `app.multimedia`, `app.plugin`, `app.process`, `app.project`, `app.realtime`, `app.services`, `app.signals`, `app.skill`, `app.topic`, `app.voice`, `app.work`, `bridge.anthropic`, `bridge.azure_speech`, `bridge.calendar`, `bridge.cerebras`, `bridge.claude_agent`, `bridge.cohere`, `bridge.deepseek`, `bridge.elevenlabs`, `bridge.fireworks`, `bridge.google`, `bridge.groq`, `bridge.huggingface`, `bridge.mail`, `bridge.mammouth`, `bridge.matrix`, `bridge.mistral`, `bridge.models_dev`, `bridge.n8n`, `bridge.nextcloud`, `bridge.nvidia`, `bridge.one_bot`, `bridge.openai`, `bridge.openai_messages`, `bridge.openrouter`, `bridge.perplexity`, `bridge.sunoapi`, `bridge.systemone`, `bridge.telegram`, `bridge.together`, `bridge.whatsapp`, `bridge.xai`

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

| Méthode | Chemin déclaré | Module | Handler | Source |
|---|---|---|---|---|
| DELETE | `/api/agents/{id}` | `app.agent` | `archive` | `back/app/agent/archive.rs:30` |
| GET | `/api/agents/avatar-generation` | `app.agent` | `available` | `back/app/agent/avatar/generation.rs:26` |
| POST | `/api/agents/{id}/avatar/generate` | `app.agent` | `generate` | `back/app/agent/avatar/generation.rs:31` |
| POST | `/api/agents/{id}/avatar` | `app.agent` | `upload` | `back/app/agent/avatar.rs:41` |
| DELETE | `/api/agents/{id}/avatar` | `app.agent` | `remove` | `back/app/agent/avatar.rs:41` |
| POST | `/api/agents` | `app.agent` | `create` | `back/app/agent/creation.rs:53` |
| PUT | `/api/agents/{id}` | `app.agent` | `update` | `back/app/agent/edit.rs:45` |
| GET | `/api/agents` | `app.agent` | `list` | `back/app/agent/management_read.rs:33` |
| GET | `/api/agents/selection` | `app.agent` | `selection` | `back/app/agent/management_read.rs:34` |
| GET | `/api/agents/{id}` | `app.agent` | `detail` | `back/app/agent/management_read.rs:35` |
| GET | `/api/agents/{id}/avatar` | `app.agent` | `avatar` | `back/app/agent/management_read.rs:36` |
| GET | `/api/agent/openai/models` | `app.agent` | `agents` | `back/app/agent/openai.rs:27` |
| GET | `/api/janus/openai/models` | `app.agent` | `aliases` | `back/app/agent/openai.rs:28` |
| GET | `/api/agents/drivers` | `app.agent` | `list_drivers` | `back/app/agent/preparation.rs:50` |
| GET | `/api/agents/titles` | `app.agent` | `list_titles` | `back/app/agent/preparation.rs:56` |
| POST | `/api/agents/titles` | `app.agent` | `catalogue::create_title` | `back/app/agent/preparation.rs:56` |
| GET | `/api/agents/titles/{id}` | `app.agent` | `read_title` | `back/app/agent/preparation.rs:60` |
| PUT | `/api/agents/titles/{id}` | `app.agent` | `catalogue::update_title` | `back/app/agent/preparation.rs:60` |
| DELETE | `/api/agents/titles/{id}` | `app.agent` | `catalogue::delete_title` | `back/app/agent/preparation.rs:60` |
| GET | `/api/agents/groups` | `app.agent` | `list_groups` | `back/app/agent/preparation.rs:66` |
| POST | `/api/agents/groups` | `app.agent` | `catalogue::create_group` | `back/app/agent/preparation.rs:66` |
| GET | `/api/agents/groups/{id}` | `app.agent` | `read_group` | `back/app/agent/preparation.rs:70` |
| PUT | `/api/agents/groups/{id}` | `app.agent` | `catalogue::update_group` | `back/app/agent/preparation.rs:70` |
| DELETE | `/api/agents/groups/{id}` | `app.agent` | `catalogue::delete_group` | `back/app/agent/preparation.rs:70` |
| GET | `/api/agents/managers` | `app.agent` | `list_managers` | `back/app/agent/preparation.rs:76` |
| GET | `/api/agents/teams/agents` | `app.agent` | `agents` | `back/app/agent/team_membership.rs:30` |
| PUT | `/api/agents/teams/{team}/members/{agent}` | `app.agent` | `change_membership` | `back/app/agent/team_membership.rs:31` |
| GET | `/api/browser/status` | `app.browser` | `status` | `back/app/browser/mod.rs:29` |
| POST | `/api/browser/network/authorize` | `app.browser` | `network::authorize` | `back/app/browser/mod.rs:30` |
| GET | `/api/calendars/personal` | `app.calendar` | `personal` | `back/app/calendar/router.rs:31` |
| GET | `/api/calendars` | `app.calendar` | `list` | `back/app/calendar/router.rs:32` |
| POST | `/api/calendars` | `app.calendar` | `feed_commands::create` | `back/app/calendar/router.rs:32` |
| GET | `/api/calendars/{id}` | `app.calendar` | `detail` | `back/app/calendar/router.rs:33` |
| PUT | `/api/calendars/{id}` | `app.calendar` | `feed_commands::update` | `back/app/calendar/router.rs:33` |
| DELETE | `/api/calendars/{id}` | `app.calendar` | `feed_commands::delete` | `back/app/calendar/router.rs:33` |
| POST | `/api/calendars/{id}/test` | `app.calendar` | `feed_commands::test` | `back/app/calendar/router.rs:39` |
| GET | `/api/calendars/connection-options` | `app.calendar` | `connection_options` | `back/app/calendar/router.rs:40` |
| GET | `/api/calendars/resources` | `app.calendar` | `resources` | `back/app/calendar/router.rs:41` |
| GET | `/api/calendars/reminders` | `app.calendar` | `execution_read::reminders` | `back/app/calendar/router.rs:42` |
| POST | `/api/calendars/{id}/executions/{trigger}/relaunch` | `app.calendar` | `dispatch::relaunch` | `back/app/calendar/router.rs:43` |
| GET | `/api/calendars/events` | `app.calendar` | `event_read::list` | `back/app/calendar/router.rs:47` |
| POST | `/api/calendars/execution-states` | `app.calendar` | `execution_read::execution_states` | `back/app/calendar/router.rs:48` |
| GET | `/api/calendars/{id}/sync-runs` | `app.calendar` | `journal::sync_runs` | `back/app/calendar/router.rs:52` |
| GET | `/api/calendars/{id}/conflicts` | `app.calendar` | `journal::conflicts` | `back/app/calendar/router.rs:53` |
| GET | `/api/calendars/{id}/process-options` | `app.calendar` | `event_commands::process_options` | `back/app/calendar/router.rs:54` |
| POST | `/api/calendars/{id}/events` | `app.calendar` | `event_commands::create` | `back/app/calendar/router.rs:58` |
| GET | `/api/calendars/{id}/events/{event}` | `app.calendar` | `event_read::detail` | `back/app/calendar/router.rs:59` |
| PUT | `/api/calendars/{id}/events/{event}` | `app.calendar` | `event_commands::update` | `back/app/calendar/router.rs:59` |
| DELETE | `/api/calendars/{id}/events/{event}` | `app.calendar` | `event_commands::delete` | `back/app/calendar/router.rs:59` |
| POST | `/api/calendars/{id}/events/{event}/resolve` | `app.calendar` | `event_commands::resolve` | `back/app/calendar/router.rs:65` |
| GET | `/api/calendars/{id}/events/{event}/history` | `app.calendar` | `journal::history` | `back/app/calendar/router.rs:69` |
| GET | `/api/calendars/{id}/events/{event}/actions` | `app.calendar` | `journal::actions` | `back/app/calendar/router.rs:73` |
| POST | `/api/calendars/{id}/events/{event}/actions` | `app.calendar` | `event_commands::add_action` | `back/app/calendar/router.rs:73` |
| PUT | `/api/calendars/{id}/events/{event}/actions/{action}` | `app.calendar` | `event_commands::update_action` | `back/app/calendar/router.rs:77` |
| GET | `/api/chat/rooms/active-agents` | `app.chat` | `read` | `back/app/chat/active_agents.rs:15` |
| POST | `/api/chat/rooms/{room_id}/activity/{round_id}/control` | `app.chat` | `control::apply` | `back/app/chat/activity_router.rs:30` |
| GET | `/api/chat/rooms/{room_id}/activity/{round_id}/stream` | `app.chat` | `follow` | `back/app/chat/activity_router.rs:34` |
| GET | `/api/chat/rooms/{room_id}/calls/status` | `app.chat` | `status` | `back/app/chat/calls.rs:114` |
| GET | `/api/chat/rooms/{room_id}/calls/active` | `app.chat` | `active` | `back/app/chat/calls.rs:115` |
| POST | `/api/chat/rooms/{room_id}/calls` | `app.chat` | `start` | `back/app/chat/calls.rs:116` |
| POST | `/api/chat/rooms/{room_id}/calls/{call_id}/candidates` | `app.chat` | `candidates` | `back/app/chat/calls.rs:117` |
| DELETE | `/api/chat/rooms/{room_id}/calls/{call_id}` | `app.chat` | `stop` | `back/app/chat/calls.rs:121` |
| GET | `/api/chat/rooms/{room_id}/deep` | `app.chat` | `room` | `back/app/chat/deep_router.rs:35` |
| GET | `/api/chat/rooms/{room_id}/deep/{submission_id}/events` | `app.chat` | `events` | `back/app/chat/deep_router.rs:36` |
| POST | `/api/chat/rooms/{room_id}/deep/{submission_id}/stop` | `app.chat` | `stop` | `back/app/chat/deep_router.rs:40` |
| POST | `/api/chat/desktop-screen/poll` | `app.chat` | `poll` | `back/app/chat/desktop_screen.rs:44` |
| DELETE | `/api/chat/desktop-screen` | `app.chat` | `disconnect` | `back/app/chat/desktop_screen.rs:45` |
| POST | `/api/chat/desktop-screen/{identifier}/complete` | `app.chat` | `complete` | `back/app/chat/desktop_screen.rs:46` |
| GET | `/api/chat/rooms/{room_id}/messages/{message_id}/previews` | `app.chat` | `list` | `back/app/chat/history_router/previews.rs:18` |
| GET | `/api/chat/rooms/{room_id}/messages/{message_id}/previews/image` | `app.chat` | `image::read` | `back/app/chat/history_router/previews.rs:22` |
| GET | `/api/chat/rooms/{room_id}/messages/{message_id}/previews/html/{index}` | `app.chat` | `html::read` | `back/app/chat/history_router/previews.rs:26` |
| GET | `/api/chat/rooms/{room_id}/messages/{message_id}/previews/content` | `app.chat` | `content` | `back/app/chat/history_router/previews.rs:30` |
| PATCH | `/api/chat/rooms/{room_id}/topic` | `app.chat` | `change_default` | `back/app/chat/history_router/topics.rs:11` |
| PATCH | `/api/chat/rooms/{room_id}/messages/{message_id}/topic` | `app.chat` | `reassign` | `back/app/chat/history_router/topics.rs:12` |
| GET | `/api/chat/rooms/{room_id}/work` | `app.chat` | `panels::work` | `back/app/chat/history_router.rs:39` |
| GET | `/api/chat/rooms/{room_id}/processes` | `app.chat` | `panels::processes` | `back/app/chat/history_router.rs:40` |
| GET | `/api/chat/rooms/{room_id}/documents` | `app.chat` | `panels::documents` | `back/app/chat/history_router.rs:41` |
| POST | `/api/chat/rooms/{room_id}/documents` | `app.chat` | `panels::create_document` | `back/app/chat/history_router.rs:41` |
| GET | `/api/chat/rooms/{room_id}` | `app.chat` | `read_room` | `back/app/chat/history_router.rs:53` |
| GET | `/api/chat/rooms/{room_id}/messages` | `app.chat` | `messages::read` | `back/app/chat/history_router.rs:54` |
| GET | `/api/chat/inbox` | `app.chat` | `read` | `back/app/chat/inbox_router.rs:17` |
| GET | `/api/chat/rooms/{room_id}/messages/{message_id}/mcp-apps/{presentation_id}` | `app.chat` | `mcp_apps::open` | `back/app/chat/interaction_router.rs:27` |
| POST | `/api/chat/rooms/{room_id}/messages/{message_id}/mcp-apps/{presentation_id}` | `app.chat` | `mcp_apps::filter` | `back/app/chat/interaction_router.rs:27` |
| GET | `/api/chat/rooms/{room_id}/interactions/{interaction_id}` | `app.chat` | `read` | `back/app/chat/interaction_router.rs:31` |
| POST | `/api/chat/rooms/{room_id}/interactions/{interaction_id}/answer` | `app.chat` | `answer::capture` | `back/app/chat/interaction_router.rs:35` |
| POST | `/api/chat/rooms/{room_id}/dictation` | `app.chat` | `transcribe` | `back/app/chat/message_router/dictation.rs:12` |
| DELETE | `/api/chat/rooms/{room_id}/draft/files/{key}` | `app.chat` | `discard` | `back/app/chat/message_router/draft/files.rs:8` |
| POST | `/api/chat/rooms/{room_id}/draft/files/{key}` | `app.chat` | `super::upload::receive` | `back/app/chat/message_router/draft/files.rs:8` |
| GET | `/api/chat/rooms/{room_id}/draft` | `app.chat` | `read` | `back/app/chat/message_router/draft.rs:33` |
| PUT | `/api/chat/rooms/{room_id}/draft` | `app.chat` | `write` | `back/app/chat/message_router/draft.rs:33` |
| POST | `/api/chat/rooms/{room_id}/attachments` | `app.chat` | `upload::direct` | `back/app/chat/message_router/draft.rs:35` |
| POST | `/api/chat/rooms/{room_id}/messages` | `app.chat` | `create` | `back/app/chat/message_router.rs:45` |
| GET | `/api/chat/objects/{uri}/conversation` | `app.chat` | `read` | `back/app/chat/preference_router/documents.rs:6` |
| PUT | `/api/chat/objects/{uri}/conversation` | `app.chat` | `write` | `back/app/chat/preference_router/documents.rs:6` |
| GET | `/api/chat/documents/{document_id}/conversation` | `app.chat` | `read` | `back/app/chat/preference_router/documents.rs:6` |
| PUT | `/api/chat/documents/{document_id}/conversation` | `app.chat` | `write` | `back/app/chat/preference_router/documents.rs:6` |
| GET | `/api/chat/emojis/frequent` | `app.chat` | `frequent` | `back/app/chat/preference_router/emojis.rs:9` |
| POST | `/api/chat/emojis/usage` | `app.chat` | `record` | `back/app/chat/preference_router/emojis.rs:10` |
| GET | `/api/chat/identities` | `app.chat` | `list` | `back/app/chat/preference_router/identities.rs:6` |
| PUT | `/api/chat/identities/{service_id}` | `app.chat` | `link` | `back/app/chat/preference_router/identities.rs:10` |
| DELETE | `/api/chat/identities/{service_id}` | `app.chat` | `unlink` | `back/app/chat/preference_router/identities.rs:10` |
| POST | `/api/chat/rooms/{room_id}/mute` | `app.chat` | `mute` | `back/app/chat/preference_router.rs:43` |
| PATCH | `/api/chat/rooms/{room_id}` | `app.chat` | `presentation` | `back/app/chat/preference_router.rs:44` |
| PATCH | `/api/chat/rooms/{room_id}/archive` | `app.chat` | `archive` | `back/app/chat/preference_router.rs:45` |
| GET | `/api/chat/push/configuration` | `app.chat` | `configuration` | `back/app/chat/push_router.rs:22` |
| POST | `/api/chat/push/subscriptions` | `app.chat` | `register` | `back/app/chat/push_router.rs:23` |
| DELETE | `/api/chat/push/subscriptions` | `app.chat` | `disable` | `back/app/chat/push_router.rs:23` |
| POST | `/api/chat/rooms/{room_id}/read` | `app.chat` | `mark_read` | `back/app/chat/read_marker_router.rs:22` |
| GET | `/api/chat/rooms/{room_id}/calls/status` | `app.chat` | `status` | `back/app/chat/recipients_router/calls.rs:23` |
| GET | `/api/chat/recipients` | `app.chat` | `recipients` | `back/app/chat/recipients_router.rs:46` |
| GET | `/api/chat/status` | `app.chat` | `status` | `back/app/chat/recipients_router.rs:47` |
| GET | `/api/chat/viewer-agents` | `app.chat` | `presentation::viewers` | `back/app/chat/recipients_router.rs:48` |
| GET | `/api/chat/agents/{agent_id}/avatar` | `app.chat` | `presentation::avatar` | `back/app/chat/recipients_router.rs:49` |
| GET | `/api/chat/agents/{agent_id}/profile` | `app.chat` | `presentation::profile` | `back/app/chat/recipients_router.rs:50` |
| GET | `/api/chat/rooms/{room_id}/commands` | `app.chat` | `presentation::commands` | `back/app/chat/recipients_router.rs:56` |
| GET | `/api/chat/rooms/{room_id}/commands` | `app.chat` | `commands` | `back/app/chat/recipients_router.rs:62` |
| GET | `/api/chat/rooms/participants` | `app.chat` | `read` | `back/app/chat/room_list_router/participants.rs:5` |
| GET | `/api/chat/rooms` | `app.chat` | `read_rooms` | `back/app/chat/room_list_router.rs:28` |
| POST | `/api/chat/rooms` | `app.chat` | `create` | `back/app/chat/room_router.rs:34` |
| GET | `/api/chat/rooms/{room_id}/speech/status` | `app.chat` | `read` | `back/app/chat/speech_status.rs:35` |
| POST | `/api/chat/rooms/{room_id}/messages/{message_id}/speech` | `app.chat` | `playback::synthesize` | `back/app/chat/speech_status.rs:36` |
| POST | `/api/code/sessions/{id}/heartbeat` | `app.code` | `heartbeat` | `back/app/code/editor/controls.rs:8` |
| POST | `/api/code/sessions/{id}/navigate` | `app.code` | `navigate` | `back/app/code/editor/controls.rs:9` |
| POST | `/api/code/workspaces/{id}/sessions` | `app.code` | `open` | `back/app/code/editor/opening.rs:8` |
| POST | `/api/code/sessions/{id}/resume` | `app.code` | `resume` | `back/app/code/editor/opening.rs:9` |
| GET | `/api/code/gateway/{id}/launch` | `app.code` | `page` | `back/app/code/editor.rs:75` |
| POST | `/api/code/gateway/{id}/launch` | `app.code` | `launch` | `back/app/code/editor.rs:75` |
| GET | `/api/chat/rooms/{room_id}/repositories` | `app.code` | `discover` | `back/app/code/repositories/rooms.rs:11` |
| POST | `/api/chat/rooms/{room_id}/repositories` | `app.code` | `open` | `back/app/code/repositories/rooms.rs:11` |
| POST | `/api/chat/rooms/{room_id}/messages/{message_id}/previews/repository` | `app.code` | `open` | `back/app/code/repositories/rooms.rs:15` |
| POST | `/api/code/agents/{agent}/repository` | `app.code` | `register` | `back/app/code/repositories.rs:36` |
| GET | `/api/code/workspaces/{id}` | `app.code` | `workspace` | `back/app/code/repositories.rs:37` |
| GET | `/api/code/rooms/{room}` | `app.code` | `room_workspaces` | `back/app/code/repositories.rs:38` |
| GET | `/api/connections/personal` | `app.connection` | `personal::list` | `back/app/connection/administration.rs:45` |
| GET | `/api/connections/user-options` | `app.connection` | `personal::users` | `back/app/connection/administration.rs:46` |
| PATCH | `/api/connections/personal/{id}` | `app.connection` | `personal::update` | `back/app/connection/administration.rs:47` |
| DELETE | `/api/connections/personal/{id}` | `app.connection` | `personal::remove` | `back/app/connection/administration.rs:47` |
| GET | `/api/connections` | `app.connection` | `list` | `back/app/connection/administration.rs:51` |
| GET | `/api/connections/overview` | `app.connection` | `overview` | `back/app/connection/administration.rs:52` |
| GET | `/api/connections/find-by-param` | `app.connection` | `find_by_parameter` | `back/app/connection/administration.rs:53` |
| GET | `/api/connections/service-options` | `app.connection` | `service_options` | `back/app/connection/administration.rs:54` |
| GET | `/api/connections/permission-options` | `app.connection` | `permission_options` | `back/app/connection/administration.rs:55` |
| GET | `/api/connections/{id}` | `app.connection` | `detail` | `back/app/connection/administration.rs:59` |
| GET | `/api/connections/{id}/params` | `app.connection` | `read_params` | `back/app/connection/administration.rs:60` |
| GET | `/api/connections/{id}/params/{name}` | `app.connection` | `read_param` | `back/app/connection/administration.rs:61` |
| POST | `/api/connections` | `app.connection` | `create` | `back/app/connection/administration.rs:62` |
| PATCH | `/api/connections/{id}` | `app.connection` | `update` | `back/app/connection/administration.rs:63` |
| DELETE | `/api/connections/{id}` | `app.connection` | `remove` | `back/app/connection/administration.rs:63` |
| POST | `/api/connections/{id}/params` | `app.connection` | `add_param` | `back/app/connection/administration.rs:64` |
| POST | `/api/connections/{id}/params/bulk` | `app.connection` | `add_params` | `back/app/connection/administration.rs:65` |
| PATCH | `/api/connections/{id}/params/{name}` | `app.connection` | `patch_param` | `back/app/connection/administration.rs:66` |
| DELETE | `/api/connections/{id}/params/{name}` | `app.connection` | `remove_param` | `back/app/connection/administration.rs:66` |
| PUT | `/api/connections/{id}/management-scope` | `app.connection` | `delegation` | `back/app/connection/administration.rs:70` |
| PUT | `/api/connections/{id}/work-delegation-scope` | `app.connection` | `work_delegation` | `back/app/connection/administration.rs:71` |
| PUT | `/api/connections/{id}/voice-auto-answer` | `app.connection` | `voice_auto_answer` | `back/app/connection/administration.rs:75` |
| GET | `/api/connections/{id}/oauth` | `app.connection` | `status` | `back/app/connection/calendar_oauth.rs:39` |
| DELETE | `/api/connections/{id}/oauth` | `app.connection` | `disconnect` | `back/app/connection/calendar_oauth.rs:39` |
| POST | `/api/connections/{id}/oauth/start` | `app.connection` | `start` | `back/app/connection/calendar_oauth.rs:43` |
| POST | `/api/connections/{id}/oauth/callback` | `app.connection` | `complete` | `back/app/connection/calendar_oauth.rs:44` |
| POST | `/api/connections/test-mcp-tools` | `app.connection` | `preview` | `back/app/connection/diagnostics.rs:33` |
| POST | `/api/connections/{id}/test` | `app.connection` | `test_saved` | `back/app/connection/diagnostics.rs:34` |
| GET | `/api/connections/oauth/client-metadata/loopback/{scheme}/{host}/{port}` | `app.connection` | `loopback` | `back/app/connection/metadata.rs:19` |
| POST | `/api/connections/{id}/oauth/device` | `app.connection` | `device` | `back/app/connection/oauth.rs:34` |
| GET | `/api/connections/function-permissions` | `app.connection` | `permanent` | `back/app/connection/policy_router.rs:43` |
| GET | `/api/connections/{id}/functions` | `app.connection` | `functions` | `back/app/connection/policy_router.rs:44` |
| PUT | `/api/connections/{id}/functions/{name}` | `app.connection` | `set_local` | `back/app/connection/policy_router.rs:45` |
| PUT | `/api/connections/{id}/functions/{name}/global` | `app.connection` | `set_global` | `back/app/connection/policy_router.rs:46` |
| PUT | `/api/connections/{id}/capabilities` | `app.connection` | `set_exact` | `back/app/connection/policy_router.rs:50` |
| POST | `/api/connections/refresh-tools` | `app.connection` | `refresh` | `back/app/connection/refresh.rs:25` |
| POST | `/api/connections/sync-integrated` | `app.connection` | `refresh` | `back/app/connection/refresh.rs:26` |
| GET | `/api/connections/{id}/sharing` | `app.connection` | `inspect` | `back/app/connection/resources.rs:47` |
| PUT | `/api/connections/{id}/sharing` | `app.connection` | `replace` | `back/app/connection/resources.rs:47` |
| GET | `/api/connections/shared` | `app.connection` | `shared` | `back/app/connection/resources.rs:48` |
| POST | `/api/console/host-key/scan` | `app.console` | `scan` | `back/app/console/router.rs:40` |
| POST | `/api/console/connections/{id}/test` | `app.console` | `test_connection` | `back/app/console/router.rs:41` |
| GET | `/api/console/connections/{id}/software` | `app.console` | `software` | `back/app/console/router.rs:42` |
| GET | `/api/console/executor/availability` | `app.console` | `availability` | `back/app/console/router.rs:43` |
| GET | `/api/console/executor/status` | `app.console` | `executor_status` | `back/app/console/router.rs:44` |
| POST | `/api/console/executor/action` | `app.console` | `executor_action` | `back/app/console/router.rs:45` |
| POST | `/api/console/connections/{id}/generate-key` | `app.console` | `generate_key` | `back/app/console/router.rs:46` |
| POST | `/api/console/connections/{id}/install-helper` | `app.console` | `install_helper` | `back/app/console/router.rs:50` |
| DELETE | `/api/console/connections/{id}/helper` | `app.console` | `remove_helper` | `back/app/console/router.rs:54` |
| POST | `/api/console/connections/{id}/install-editor` | `app.console` | `install_editor` | `back/app/console/router.rs:58` |
| POST | `/api/console/embedded/provision` | `app.console` | `provision_embedded` | `back/app/console/router.rs:62` |
| GET | `/api/address-books/personal` | `app.contact` | `personal` | `back/app/contact/books.rs:28` |
| GET | `/api/address-books/{connection}/contacts` | `app.contact` | `list` | `back/app/contact/books.rs:29` |
| POST | `/api/address-books/{connection}/contacts` | `app.contact` | `create` | `back/app/contact/books.rs:29` |
| GET | `/api/address-books/{connection}/contacts/{contact}` | `app.contact` | `detail` | `back/app/contact/books.rs:33` |
| PUT | `/api/address-books/{connection}/contacts/{contact}` | `app.contact` | `update` | `back/app/contact/books.rs:33` |
| DELETE | `/api/address-books/{connection}/contacts/{contact}` | `app.contact` | `remove` | `back/app/contact/books.rs:33` |
| GET | `/api/address-books/{connection}/carddav` | `app.contact` | `list` | `back/app/contact/carddav.rs:30` |
| GET | `/api/address-books/{connection}/carddav/{card}` | `app.contact` | `read` | `back/app/contact/carddav.rs:31` |
| PUT | `/api/address-books/{connection}/carddav/{card}` | `app.contact` | `put` | `back/app/contact/carddav.rs:31` |
| DELETE | `/api/address-books/{connection}/carddav/{card}` | `app.contact` | `delete` | `back/app/contact/carddav.rs:31` |
| DELETE | `/api/contacts/{id}` | `app.contact` | `forget` | `back/app/contact/forget_http.rs:24` |
| GET | `/api/contacts` | `app.contact` | `list` | `back/app/contact/router.rs:31` |
| GET | `/api/contacts/defaults` | `app.contact` | `defaults` | `back/app/contact/router.rs:32` |
| GET | `/api/contacts/discovery` | `app.contact` | `discovery` | `back/app/contact/router.rs:33` |
| GET | `/api/contacts/{id}` | `app.contact` | `detail` | `back/app/contact/router.rs:34` |
| POST | `/api/contacts` | `app.contact` | `create` | `back/app/contact/router.rs:35` |
| PATCH | `/api/contacts/{id}` | `app.contact` | `update` | `back/app/contact/router.rs:36` |
| POST | `/api/contacts/{id}/merge` | `app.contact` | `merge_contacts` | `back/app/contact/router.rs:37` |
| DELETE | `/api/contacts/{id}` | `app.contact` | `no_storage` | `back/app/contact/router.rs:43` |
| GET | `/api/conversations/messages` | `app.conversation` | `messages` | `back/app/conversation/monitoring.rs:22` |
| GET | `/api/conversations/rounds/{round_id}` | `app.conversation` | `read` | `back/app/conversation/rounds.rs:63` |
| DELETE | `/api/conversations/rounds/{round_id}` | `app.conversation` | `remove` | `back/app/conversation/rounds.rs:63` |
| PUT | `/api/conversations/rounds/{round_id}/topic` | `app.conversation` | `assign` | `back/app/conversation/rounds.rs:67` |
| GET | `/api/conversations/rounds/{round_id}/dataset` | `app.conversation` | `dataset` | `back/app/conversation/rounds.rs:68` |
| POST | `/api/conversations/rounds/{round_id}/delivery-resolution` | `app.conversation` | `delivery::resolve` | `back/app/conversation/rounds.rs:69` |
| GET | `/api/conversations/agents/{agent_id}/active-work` | `app.conversation` | `active::list` | `back/app/conversation/rounds.rs:73` |
| GET | `/api/dashboard` | `app.dashboard` | `read` | `back/app/dashboard/router.rs:27` |
| GET | `/api/datasets/tags` | `app.dataset` | `tags` | `back/app/dataset/router/organization.rs:8` |
| POST | `/api/datasets/tags` | `app.dataset` | `create` | `back/app/dataset/router/organization.rs:8` |
| PUT | `/api/datasets/tags/{id}` | `app.dataset` | `update` | `back/app/dataset/router/organization.rs:9` |
| DELETE | `/api/datasets/tags/{id}` | `app.dataset` | `remove` | `back/app/dataset/router/organization.rs:9` |
| POST | `/api/datasets/tags/{id}/sort` | `app.dataset` | `sort` | `back/app/dataset/router/organization.rs:10` |
| GET | `/api/datasets/library/facets` | `app.dataset` | `facets` | `back/app/dataset/router/organization.rs:11` |
| POST | `/api/datasets/library/move` | `app.dataset` | `move_placement` | `back/app/dataset/router/organization.rs:12` |
| PUT | `/api/datasets/{id}/classification` | `app.dataset` | `classify` | `back/app/dataset/router/organization.rs:13` |
| GET | `/api/datasets` | `app.dataset` | `list` | `back/app/dataset/router.rs:36` |
| POST | `/api/datasets` | `app.dataset` | `create` | `back/app/dataset/router.rs:36` |
| GET | `/api/datasets/{id}` | `app.dataset` | `read` | `back/app/dataset/router.rs:37` |
| PATCH | `/api/datasets/{id}` | `app.dataset` | `patch` | `back/app/dataset/router.rs:37` |
| DELETE | `/api/datasets/{id}` | `app.dataset` | `delete` | `back/app/dataset/router.rs:37` |
| GET | `/api/datasets/{id}/usages` | `app.dataset` | `usages` | `back/app/dataset/router.rs:38` |
| PATCH | `/api/datasets/{id}/attachments/{attachment}` | `app.dataset` | `rename_attachment` | `back/app/dataset/router.rs:40` |
| GET | `/api/datasets/{id}/sharing` | `app.dataset` | `sharing` | `back/app/dataset/router.rs:44` |
| PUT | `/api/datasets/{id}/sharing` | `app.dataset` | `set_grant` | `back/app/dataset/router.rs:44` |
| PUT | `/api/datasets/{id}/sharing-level` | `app.dataset` | `replace_sharing` | `back/app/dataset/router.rs:45` |
| GET | `/api/datasets/{id}/owner` | `app.dataset` | `owner_options` | `back/app/dataset/router.rs:46` |
| PATCH | `/api/datasets/{id}/owner` | `app.dataset` | `transfer` | `back/app/dataset/router.rs:46` |
| GET | `/api/datasets/{id}/revisions` | `app.dataset` | `history` | `back/app/dataset/router.rs:47` |
| GET | `/api/datasets/{id}/revisions/{number}` | `app.dataset` | `revision` | `back/app/dataset/router.rs:48` |
| PUT | `/api/datasets/{id}/content` | `app.dataset` | `save` | `back/app/dataset/router.rs:49` |
| POST | `/api/datasets/{id}/revisions/{number}/restore` | `app.dataset` | `restore` | `back/app/dataset/router.rs:50` |
| GET | `/api/documents/library/agents` | `app.document` | `catalogue` | `back/app/document/agent_library.rs:31` |
| POST | `/api/documents/{document_id}/export-bundle` | `app.document` | `export` | `back/app/document/attachment_metadata/bundle.rs:13` |
| PATCH | `/api/documents/{document_id}/attachments/{attachment_id}` | `app.document` | `rename` | `back/app/document/attachment_metadata/changes.rs:7` |
| DELETE | `/api/documents/{document_id}/attachments/{attachment_id}` | `app.document` | `detach` | `back/app/document/attachment_metadata/changes.rs:12` |
| POST | `/api/documents/{document_id}/import-image` | `app.document` | `import_image` | `back/app/document/attachment_metadata/upload/pasted.rs:10` |
| POST | `/api/documents/{document_id}/attachments` | `app.document` | `add` | `back/app/document/attachment_metadata/upload.rs:27` |
| GET | `/api/documents/{document_id}/attachments` | `app.document` | `list` | `back/app/document/attachment_metadata.rs:33` |
| GET | `/api/documents/{document_id}/attachments/{attachment_id}/info` | `app.document` | `info` | `back/app/document/attachment_metadata.rs:35` |
| POST | `/api/documents/order/batch` | `app.document` | `move_batch` | `back/app/document/classification/batch_order.rs:15` |
| PUT | `/api/documents/tags/{tag_id}/sharing` | `app.document` | `replace` | `back/app/document/classification/folder_sharing.rs:12` |
| POST | `/api/documents/tags` | `app.document` | `create` | `back/app/document/classification/folders.rs:18` |
| PUT | `/api/documents/tags/{tag_id}` | `app.document` | `update` | `back/app/document/classification/folders.rs:19` |
| DELETE | `/api/documents/tags/{tag_id}` | `app.document` | `remove` | `back/app/document/classification/folders.rs:19` |
| PUT | `/api/documents/{document_id}/tags/{tag_id}` | `app.document` | `add` | `back/app/document/classification/folders.rs:20` |
| DELETE | `/api/documents/{document_id}/tags/{tag_id}` | `app.document` | `unassign` | `back/app/document/classification/folders.rs:20` |
| GET | `/api/documents/tag-icons` | `app.document` | `list` | `back/app/document/classification/icons.rs:14` |
| POST | `/api/documents/tag-icons` | `app.document` | `upload` | `back/app/document/classification/icons.rs:14` |
| POST | `/api/documents/icons/resolve` | `app.document` | `resolve` | `back/app/document/classification/icons.rs:15` |
| PUT | `/api/documents/{document_id}/icon` | `app.document` | `save` | `back/app/document/classification/icons.rs:16` |
| PUT | `/api/documents/{document_id}/parent` | `app.document` | `move_under` | `back/app/document/classification/nesting.rs:4` |
| PUT | `/api/documents/order` | `app.document` | `reorder` | `back/app/document/classification/order.rs:12` |
| PUT | `/api/documents/order/sort` | `app.document` | `sort` | `back/app/document/classification/sort_order.rs:9` |
| GET | `/api/documents/tags` | `app.document` | `catalogue` | `back/app/document/classification.rs:34` |
| PUT | `/api/documents/{document_id}/tags` | `app.document` | `move_document` | `back/app/document/classification.rs:40` |
| POST | `/api/documents` | `app.document` | `create` | `back/app/document/create.rs:25` |
| GET | `/api/documents/{document_id}/app-permissions` | `app.document` | `permissions` | `back/app/document/data_lifecycle/applications.rs:19` |
| PUT | `/api/documents/{document_id}/app-permissions/{app_key}/{alias}` | `app.document` | `set_permission` | `back/app/document/data_lifecycle/applications.rs:20` |
| POST | `/api/documents/{document_id}/apps/{app_id}/datasets/{alias}` | `app.document` | `dataset` | `back/app/document/data_lifecycle/applications.rs:21` |
| PATCH | `/api/documents/{document_id}` | `app.document` | `save` | `back/app/document/data_lifecycle/native_edit.rs:40` |
| POST | `/api/documents/{document_id}/content-revisions/{revision}/restore` | `app.document` | `restore` | `back/app/document/data_lifecycle/native_edit.rs:41` |
| DELETE | `/api/documents/{document_id}` | `app.document` | `remove` | `back/app/document/deletion.rs:29` |
| GET | `/api/documents/folder-collections` | `app.document` | `page` | `back/app/document/folder_collections.rs:21` |
| GET | `/api/documents/folder-collections/{folder_id}` | `app.document` | `page` | `back/app/document/folder_collections.rs:22` |
| GET | `/api/documents/formats` | `app.document` | `formats` | `back/app/document/formats.rs:17` |
| GET | `/api/documents/import-formats` | `app.document` | `import_formats` | `back/app/document/formats.rs:18` |
| POST | `/api/documents/import` | `app.document` | `upload` | `back/app/document/import.rs:38` |
| POST | `/api/documents/import-archive` | `app.document` | `expand` | `back/app/document/import.rs:39` |
| POST | `/api/documents/library` | `app.document` | `browse` | `back/app/document/library.rs:22` |
| GET | `/api/documents/keywords` | `app.document` | `keywords` | `back/app/document/library_facets.rs:25` |
| GET | `/api/documents/folders` | `app.document` | `folders` | `back/app/document/library_facets.rs:26` |
| POST | `/api/documents/library/keywords` | `app.document` | `replace_keywords` | `back/app/document/library_keywords.rs:27` |
| POST | `/api/documents/{document_id}/link-card` | `app.document` | `card` | `back/app/document/link_card.rs:49` |
| POST | `/api/documents/link-card/thumbnail` | `app.document` | `image` | `back/app/document/link_card.rs:50` |
| PATCH | `/api/documents/{document_id}/folder` | `app.document` | `relocate` | `back/app/document/logical_folder.rs:23` |
| GET | `/api/documents/owner-options` | `app.document` | `owner_options` | `back/app/document/owner_options.rs:19` |
| POST | `/api/documents/library/owners` | `app.document` | `change_owners` | `back/app/document/ownership/batch.rs:14` |
| PATCH | `/api/documents/{document_id}/owner` | `app.document` | `change_owner` | `back/app/document/ownership.rs:38` |
| GET | `/api/documents/{document_id}/internal-attachments` | `app.document` | `list` | `back/app/document/references/internal_attachments.rs:17` |
| PUT | `/api/documents/{document_id}/internal-attachments` | `app.document` | `change` | `back/app/document/references/internal_attachments.rs:17` |
| GET | `/api/documents/{document_id}/process-attachments` | `app.document` | `list` | `back/app/document/references/process.rs:5` |
| PUT | `/api/documents/{document_id}/process-attachments` | `app.document` | `change` | `back/app/document/references/process.rs:5` |
| GET | `/api/documents/{document_id}/dataset-attachments` | `app.document` | `list_data` | `back/app/document/references.rs:29` |
| PUT | `/api/documents/{document_id}/dataset-attachments` | `app.document` | `add_data` | `back/app/document/references.rs:29` |
| DELETE | `/api/documents/{document_id}/dataset-attachments/{dataset_id}` | `app.document` | `remove_data` | `back/app/document/references.rs:30` |
| PUT | `/api/documents/{document_id}/grants/{agent_id}` | `app.document` | `add` | `back/app/document/sharing_level/owner.rs:6` |
| DELETE | `/api/documents/{document_id}/grants/{agent_id}` | `app.document` | `remove` | `back/app/document/sharing_level/owner.rs:6` |
| PUT | `/api/documents/{document_id}/sharing-level` | `app.document` | `replace` | `back/app/document/sharing_level.rs:46` |
| PUT | `/api/documents/{document_id}/sharing` | `app.document` | `set_grant` | `back/app/document/sharing_level.rs:47` |
| PUT | `/api/documents/{document_id}/collaborators/{agent_id}` | `app.document` | `set_collaborator` | `back/app/document/sharing_level.rs:48` |
| DELETE | `/api/documents/{document_id}/collaborators/{agent_id}` | `app.document` | `remove_collaborator` | `back/app/document/sharing_level.rs:48` |
| PATCH | `/api/documents/{document_id}/global-access` | `app.document` | `set_global_access` | `back/app/document/sharing_level.rs:52` |
| GET | `/api/documents/{document_id}/sharing` | `app.document` | `document` | `back/app/document/sharing_reads.rs:27` |
| GET | `/api/documents/tags/{tag_id}/sharing` | `app.document` | `folder` | `back/app/document/sharing_reads.rs:28` |
| GET | `/api/documents/{document_id}/content-revisions/{revision}/diff` | `app.document` | `compare` | `back/app/document/source/diff.rs:16` |
| GET | `/api/documents/{document_id}` | `app.document` | `detail` | `back/app/document/source.rs:30` |
| GET | `/api/documents/{document_id}/source` | `app.document` | `source` | `back/app/document/source.rs:31` |
| GET | `/api/documents/{document_id}/content-revisions` | `app.document` | `history` | `back/app/document/source.rs:32` |
| GET | `/api/documents/{document_id}/content-revisions/{revision}` | `app.document` | `revision_detail` | `back/app/document/source.rs:36` |
| GET | `/api/documents/{id}/summary` | `app.document` | `read` | `back/app/document/summary_http.rs:41` |
| PUT | `/api/documents/{id}/summary` | `app.document` | `manual::edit` | `back/app/document/summary_http.rs:41` |
| POST | `/api/documents/{id}/summary/regenerate` | `app.document` | `regenerate` | `back/app/document/summary_http.rs:45` |
| GET | `/api/documents/{document_id}/attachments/{attachment_id}` | `app.document` | `read` | `back/app/document/text_attachments.rs:27` |
| POST | `/api/documents/{document_id}/thumbnail` | `app.document` | `document` | `back/app/document/thumbnail.rs:43` |
| GET | `/api/documents/{document_id}/thumbnail` | `app.document` | `current_thumbnail` | `back/app/document/thumbnail.rs:43` |
| GET | `/api/documents/{document_id}/attachments/{attachment_id}/thumbnail` | `app.document` | `attachment::read` | `back/app/document/thumbnail.rs:49` |
| GET | `/api/dream/events` | `app.dream` | `catalog` | `back/app/dream/events/api.rs:18` |
| PUT | `/api/dream/events` | `app.dream` | `publish` | `back/app/dream/events/api.rs:18` |
| POST | `/api/dream/events/simulate` | `app.dream` | `simulate` | `back/app/dream/events/api.rs:19` |
| POST | `/api/dream/events/rules/{key}/suspend` | `app.dream` | `suspend` | `back/app/dream/events/api.rs:20` |
| POST | `/api/dream/events/rules/{key}/resume` | `app.dream` | `resume` | `back/app/dream/events/api.rs:21` |
| GET | `/api/dream/events/deliveries` | `app.dream` | `history` | `back/app/dream/events/api.rs:22` |
| GET | `/api/dream/events/trace` | `app.dream` | `trace` | `back/app/dream/events/api.rs:23` |
| GET | `/api/dream/events/diagnostics` | `app.dream` | `diagnostics` | `back/app/dream/events/api.rs:24` |
| POST | `/api/dream/events/deliveries/{id}/retry` | `app.dream` | `retry` | `back/app/dream/events/api.rs:25` |
| POST | `/api/dream/memory/{item_id}/actions/{action}` | `app.dream` | `super::manual::run` | `back/app/dream/receipts.rs:28` |
| GET | `/api/dream/runtime` | `app.dream` | `super::monitoring::runtime` | `back/app/dream/receipts.rs:33` |
| GET | `/api/dream/overview` | `app.dream` | `super::monitoring::overview` | `back/app/dream/receipts.rs:34` |
| GET | `/api/dream/receipts` | `app.dream` | `list` | `back/app/dream/receipts.rs:35` |
| GET | `/api/dream/receipts/{receipt_id}` | `app.dream` | `detail` | `back/app/dream/receipts.rs:36` |
| GET | `/api/dream/topic-assignment` | `app.dream` | `super::topic::audit` | `back/app/dream/receipts.rs:37` |
| GET | `/api/dream/memory/{item_id}/actions` | `app.dream` | `super::actions::available` | `back/app/dream/receipts.rs:38` |
| GET | `/api/file-share/items/{item_id}/thumbnail` | `app.file_share` | `indexed_thumbnail` | `back/app/file_share/catalogue_resources/preview.rs:28` |
| GET | `/api/file-share/items/{item_id}/resources/{entry_id}/content` | `app.file_share` | `content` | `back/app/file_share/catalogue_resources/preview.rs:32` |
| GET | `/api/file-share/items/{item_id}/resources/{entry_id}/thumbnail` | `app.file_share` | `thumbnail` | `back/app/file_share/catalogue_resources/preview.rs:36` |
| GET | `/api/file-share/items/{item_id}/resources` | `app.file_share` | `list` | `back/app/file_share/catalogue_resources.rs:24` |
| PATCH | `/api/file-share/browser/entry` | `app.file_share` | `rename` | `back/app/file_share/console_browser.rs:153` |
| DELETE | `/api/file-share/browser/entry` | `app.file_share` | `remove` | `back/app/file_share/console_browser.rs:153` |
| GET | `/api/file-share/browser/entries` | `app.file_share` | `entries` | `back/app/file_share/console_browser.rs:161` |
| GET | `/api/file-share/browser/info` | `app.file_share` | `info` | `back/app/file_share/console_browser.rs:162` |
| GET | `/api/file-share/browser/search` | `app.file_share` | `search` | `back/app/file_share/console_browser.rs:163` |
| GET | `/api/file-share/browser/content` | `app.file_share` | `download` | `back/app/file_share/console_browser.rs:164` |
| GET | `/api/file-share/bridges` | `app.file_share` | `bridges` | `back/app/file_share/discovery.rs:24` |
| GET | `/api/file-share/browser/schemes` | `app.file_share` | `schemes` | `back/app/file_share/discovery.rs:25` |
| GET | `/api/file-share/files/{file_id}/content` | `app.file_share` | `download` | `back/app/file_share/downloads.rs:52` |
| PATCH | `/api/file-share/files/{file_id}` | `app.file_share` | `rename` | `back/app/file_share/downloads.rs:53` |
| GET | `/api/file-share/files/{file_id}/thumbnail` | `app.file_share` | `thumbnail::direct` | `back/app/file_share/downloads.rs:57` |
| GET | `/api/file-share/browser/thumbnail` | `app.file_share` | `thumbnail::browser` | `back/app/file_share/downloads.rs:61` |
| GET | `/api/file-share/indexing` | `app.file_share` | `progress` | `back/app/file_share/indexing.rs:131` |
| POST | `/api/file-share/indexing` | `app.file_share` | `start::create` | `back/app/file_share/indexing.rs:131` |
| POST | `/api/file-share/indexing/{run_id}/cancel` | `app.file_share` | `cancel` | `back/app/file_share/indexing.rs:135` |
| POST | `/api/file-share/indexing/repairs/retry` | `app.file_share` | `retry` | `back/app/file_share/indexing.rs:136` |
| GET | `/api/file-share/browser/media/{identifier}` | `app.file_share` | `read` | `back/app/file_share/media.rs:47` |
| DELETE | `/api/file-share/browser/media/{identifier}` | `app.file_share` | `release` | `back/app/file_share/media_release.rs:17` |
| GET | `/api/connections/{id}/files` | `app.file_share` | `browse` | `back/app/file_share/personal.rs:30` |
| PATCH | `/api/connections/{id}/files` | `app.file_share` | `rename` | `back/app/file_share/personal.rs:30` |
| DELETE | `/api/connections/{id}/files` | `app.file_share` | `remove` | `back/app/file_share/personal.rs:30` |
| POST | `/api/file-share/files` | `app.file_share` | `upload` | `back/app/file_share/uploads.rs:30` |
| GET | `/api/goals/agenda` | `app.goal` | `read_agenda` | `back/app/goal/router.rs:65` |
| GET | `/api/goals/runtime-status` | `app.goal` | `runtime_status` | `back/app/goal/router.rs:66` |
| GET | `/api/goals/settings` | `app.goal` | `read_settings` | `back/app/goal/router.rs:67` |
| PATCH | `/api/goals/settings` | `app.goal` | `write_settings` | `back/app/goal/router.rs:67` |
| GET | `/api/goals/tree` | `app.goal` | `read_tree` | `back/app/goal/router.rs:71` |
| GET | `/api/goals/categories` | `app.goal` | `list_categories` | `back/app/goal/router.rs:72` |
| POST | `/api/goals/categories` | `app.goal` | `create_category` | `back/app/goal/router.rs:72` |
| PUT | `/api/goals/categories/{id}` | `app.goal` | `rename_category` | `back/app/goal/router.rs:76` |
| DELETE | `/api/goals/categories/{id}` | `app.goal` | `delete_category` | `back/app/goal/router.rs:76` |
| GET | `/api/goals/{id}/cycles` | `app.goal` | `list_cycles` | `back/app/goal/router.rs:80` |
| GET | `/api/goals` | `app.goal` | `list_goals` | `back/app/goal/router.rs:81` |
| GET | `/api/goals/process-options` | `app.goal` | `process_options` | `back/app/goal/router.rs:82` |
| GET | `/api/goals/{id}` | `app.goal` | `read_goal` | `back/app/goal/router.rs:83` |
| DELETE | `/api/goals/{id}` | `app.goal` | `delete_goal` | `back/app/goal/router.rs:83` |
| POST | `/api/goals/{id}/pause` | `app.goal` | `pause_goal` | `back/app/goal/router.rs:84` |
| POST | `/api/goals/{id}/complete` | `app.goal` | `complete_goal` | `back/app/goal/router.rs:85` |
| POST | `/api/goals` | `app.goal` | `create_goal` | `back/app/goal/router.rs:90` |
| PUT | `/api/goals/{id}` | `app.goal` | `update_goal` | `back/app/goal/router.rs:91` |
| GET | `/api/goals/referrers/messenger` | `app.goal` | `list_referrers` | `back/app/goal/router.rs:92` |
| POST | `/api/goals/{id}/resume` | `app.goal` | `resume_goal` | `back/app/goal/router.rs:93` |
| POST | `/api/goals/{id}/run-now` | `app.goal` | `queue_goal_run` | `back/app/goal/router.rs:94` |
| POST | `/api/harnesses/catalog/probe` | `app.harnesses` | `endpoints::probe` | `back/app/harnesses/router.rs:38` |
| POST | `/api/harnesses/agents/{id}/work-blockers/terminate-paused` | `app.harnesses` | `terminate_paused` | `back/app/harnesses/router.rs:40` |
| GET | `/api/harnesses/providers` | `app.harnesses` | `providers` | `back/app/harnesses/router.rs:45` |
| GET | `/api/harnesses/execution-configurations` | `app.harnesses` | `list` | `back/app/harnesses/router.rs:49` |
| PUT | `/api/harnesses/execution-configurations/{provider}` | `app.harnesses` | `save` | `back/app/harnesses/router.rs:50` |
| GET | `/api/harnesses/pipeline-options` | `app.harnesses` | `pipeline_options` | `back/app/harnesses/router.rs:51` |
| GET | `/api/harnesses/agents/{id}/work-blockers` | `app.harnesses` | `work_blockers` | `back/app/harnesses/router.rs:52` |
| GET | `/api/incidents` | `app.incident` | `incidents` | `back/app/incident/router.rs:32` |
| GET | `/api/incidents/metrics` | `app.incident` | `performance` | `back/app/incident/router.rs:33` |
| GET | `/api/incidents/recent` | `app.incident` | `recent` | `back/app/incident/router.rs:34` |
| GET | `/api/incidents/{incident_id}` | `app.incident` | `detail` | `back/app/incident/router.rs:35` |
| GET | `/api/incidents/patterns` | `app.incident` | `patterns` | `back/app/incident/router.rs:36` |
| PATCH | `/api/incidents/patterns/{pattern_id}` | `app.incident` | `review` | `back/app/incident/router.rs:37` |
| DELETE | `/api/incidents/patterns/{pattern_id}` | `app.incident` | `purge_pattern` | `back/app/incident/router.rs:37` |
| DELETE | `/api/incidents/cleanup` | `app.incident` | `purge` | `back/app/incident/router.rs:41` |
| POST | `/api/evaluation/{mechanism}/cases/{id}/restore-source` | `app.lab` | `super::restore::restore` | `back/app/lab/datasets/cases.rs:20` |
| GET | `/api/evaluation/{mechanism}/datasets/{id}/cases` | `app.lab` | `list` | `back/app/lab/datasets/cases.rs:24` |
| POST | `/api/evaluation/{mechanism}/datasets/{id}/cases` | `app.lab` | `super::create::case` | `back/app/lab/datasets/cases.rs:24` |
| DELETE | `/api/evaluation/{mechanism}/cases/{id}` | `app.lab` | `remove` | `back/app/lab/datasets/cases.rs:28` |
| PATCH | `/api/evaluation/{mechanism}/cases/{id}` | `app.lab` | `super::case_edit::update` | `back/app/lab/datasets/cases.rs:28` |
| POST | `/api/evaluation/{mechanism}/cases/{id}/duplicate` | `app.lab` | `duplicate` | `back/app/lab/datasets/cases.rs:32` |
| GET | `/api/evaluation/mechanisms` | `app.lab` | `mechanisms` | `back/app/lab/datasets/edit.rs:55` |
| PATCH | `/api/evaluation/{mechanism}/datasets/{id}/configuration` | `app.lab` | `update_configuration` | `back/app/lab/datasets/edit.rs:56` |
| POST | `/api/evaluation/{mechanism}/datasets/{id}/cases/from-work` | `app.lab` | `import` | `back/app/lab/datasets/from_work.rs:32` |
| GET | `/api/evaluation/{mechanism}/runs/{id}/human-review` | `app.lab` | `list` | `back/app/lab/datasets/reviews.rs:22` |
| POST | `/api/evaluation/{mechanism}/runs/{id}/human-review` | `app.lab` | `submit` | `back/app/lab/datasets/reviews.rs:22` |
| POST | `/api/evaluation/{mechanism}/runs/{id}/analyze` | `app.lab` | `analyze` | `back/app/lab/datasets/runs/analysis.rs:19` |
| POST | `/api/evaluation/{mechanism}/datasets/{id}/runs` | `app.lab` | `start::start` | `back/app/lab/datasets/runs.rs:28` |
| POST | `/api/evaluation/{mechanism}/runs/{id}/resume` | `app.lab` | `resume::resume` | `back/app/lab/datasets/runs.rs:32` |
| POST | `/api/evaluation/{mechanism}/runs/{id}/rejudge` | `app.lab` | `rejudge::rejudge` | `back/app/lab/datasets/runs.rs:36` |
| GET | `/api/evaluation/{mechanism}/runs/compare` | `app.lab` | `super::mcp::compare_http` | `back/app/lab/datasets/runs.rs:105` |
| POST | `/api/evaluation/{mechanism}/runs/{id}/cancel` | `app.lab` | `cancel` | `back/app/lab/datasets/runs.rs:106` |
| GET | `/api/evaluation/{mechanism}/datasets/{id}/runs` | `app.lab` | `list` | `back/app/lab/datasets/runs.rs:110` |
| GET | `/api/evaluation/{mechanism}/runs/{id}` | `app.lab` | `detail` | `back/app/lab/datasets/runs.rs:111` |
| DELETE | `/api/evaluation/{mechanism}/runs/{id}` | `app.lab` | `remove` | `back/app/lab/datasets/runs.rs:111` |
| POST | `/api/evaluation/{mechanism}/datasets/synthetic` | `app.lab` | `generate` | `back/app/lab/datasets/synthetic.rs:34` |
| POST | `/api/evaluation/{mechanism}/datasets/{id}/preview` | `app.lab` | `preview::http::handle` | `back/app/lab/datasets.rs:43` |
| GET | `/api/evaluation/executor-prompts/defaults` | `app.lab` | `create::executor_prompts` | `back/app/lab/datasets.rs:47` |
| GET | `/api/evaluation/{mechanism}/datasets` | `app.lab` | `list` | `back/app/lab/datasets.rs:51` |
| POST | `/api/evaluation/{mechanism}/datasets` | `app.lab` | `create::dataset` | `back/app/lab/datasets.rs:51` |
| GET | `/api/evaluation/{mechanism}/prompt-default` | `app.lab` | `prompt_default` | `back/app/lab/datasets.rs:55` |
| DELETE | `/api/evaluation/{mechanism}/datasets/{id}` | `app.lab` | `remove` | `back/app/lab/datasets.rs:59` |
| PATCH | `/api/evaluation/{mechanism}/datasets/{id}` | `app.lab` | `edit::update` | `back/app/lab/datasets.rs:59` |
| POST | `/api/evaluation/{mechanism}/datasets/{id}/cases/from-execution` | `app.lab` | `import` | `back/app/lab/from_execution.rs:30` |
| POST | `/api/evaluation/topic-classification/datasets/{id}/cases/from-message-range` | `app.lab` | `import` | `back/app/lab/from_message.rs:28` |
| POST | `/api/evaluation/{mechanism}/datasets/{id}/cases/from-source` | `app.lab` | `import` | `back/app/lab/from_source.rs:36` |
| POST | `/api/evaluation/{mechanism}/cases/{id}/generate-expected` | `app.lab` | `super::worker::expected` | `back/app/lab/routes.rs:27` |
| POST | `/api/evaluation/work/{id}/analyze` | `app.lab` | `super::work::analysis::handle` | `back/app/lab/routes.rs:33` |
| POST | `/api/evaluation/process-campaigns/{identity}/cancel` | `app.lab` | `super::process_campaign::cancel` | `back/app/lab/routes.rs:34` |
| POST | `/api/evaluation/process-campaigns/datasets/generate` | `app.lab` | `super::process_campaign::generate` | `back/app/lab/routes.rs:38` |
| POST | `/api/evaluation/process-campaigns/datasets` | `app.lab` | `super::process_campaign::create_dataset` | `back/app/lab/routes.rs:42` |
| POST | `/api/evaluation/process-campaigns/tests` | `app.lab` | `super::process_campaign::link_test` | `back/app/lab/routes.rs:46` |
| GET | `/api/evaluation/config` | `app.lab` | `config` | `back/app/lab/routes.rs:61` |
| GET | `/api/evaluation/process-campaigns/tests` | `app.lab` | `super::process_campaign::editor_tests` | `back/app/lab/routes.rs:62` |
| GET | `/api/evaluation/process-campaigns/{identity}` | `app.lab` | `super::process_campaign::read` | `back/app/lab/routes.rs:66` |
| GET | `/api/evaluation/process-campaigns/datasets/{identity}` | `app.lab` | `super::process_campaign::dataset` | `back/app/lab/routes.rs:70` |
| GET | `/api/evaluation/{mechanism}/runs/{run_id}/judge-repeatability` | `app.lab` | `judge_repeatability` | `back/app/lab/routes.rs:77` |
| GET | `/api/evaluation/topic-classification/message-preview` | `app.lab` | `preview` | `back/app/lab/sources.rs:29` |
| GET | `/api/evaluation/topic-classification/message-agents` | `app.lab` | `agents` | `back/app/lab/sources.rs:33` |
| GET | `/api/evaluation/topic-classification/message-people` | `app.lab` | `people` | `back/app/lab/sources.rs:37` |
| GET | `/api/evaluation/candidates` | `app.lab` | `candidates` | `back/app/lab/work.rs:26` |
| GET | `/api/evaluation/dispatcher/candidates` | `app.lab` | `dispatcher_candidates` | `back/app/lab/work.rs:27` |
| GET | `/api/evaluation/work/{id}/diagnoses` | `app.lab` | `diagnoses` | `back/app/lab/work.rs:31` |
| GET | `/api/evaluation/work` | `app.lab` | `list` | `back/app/lab/work.rs:32` |
| POST | `/api/evaluation/work` | `app.lab` | `add` | `back/app/lab/work.rs:32` |
| DELETE | `/api/evaluation/work/{id}` | `app.lab` | `remove` | `back/app/lab/work.rs:33` |
| POST | `/v1/chat/completions` | `app.lab` | `provider` | `back/app/lab/worker/candidate/executor/postgres.rs:77` |
| GET | `/api/llm-budget/me` | `app.llm` | `mine` | `back/app/llm/budget_router.rs:29` |
| GET | `/api/llm-budget/managed` | `app.llm` | `managed` | `back/app/llm/budget_router.rs:30` |
| PUT | `/api/llm-budget/policies/{user}` | `app.llm` | `set_policy` | `back/app/llm/budget_router.rs:31` |
| POST | `/api/llm-budget/requests` | `app.llm` | `request_credit` | `back/app/llm/budget_router.rs:32` |
| POST | `/api/llm-budget/grants/{user}` | `app.llm` | `grant` | `back/app/llm/budget_router.rs:33` |
| POST | `/api/llm-budget/requests/{id}/review` | `app.llm` | `review` | `back/app/llm/budget_router.rs:34` |
| DELETE | `/api/llm-calls/cleanup` | `app.llm` | `cleanup` | `back/app/llm/call_router/control.rs:12` |
| DELETE | `/api/llm-calls/{id}` | `app.llm` | `remove` | `back/app/llm/call_router/control.rs:13` |
| POST | `/api/llm-calls/{id}/stop` | `app.llm` | `stop` | `back/app/llm/call_router/control.rs:14` |
| GET | `/api/llm-calls` | `app.llm` | `list` | `back/app/llm/call_router.rs:30` |
| GET | `/api/llm-calls/running` | `app.llm` | `running` | `back/app/llm/call_router.rs:31` |
| GET | `/api/llm-calls/history` | `app.llm` | `history` | `back/app/llm/call_router.rs:32` |
| GET | `/api/llm-calls/retention/preview` | `app.llm` | `preview` | `back/app/llm/call_router.rs:33` |
| GET | `/api/llm-calls/{id}` | `app.llm` | `detail` | `back/app/llm/call_router.rs:34` |
| POST | `/api/llm/openai/responses/compact` | `app.llm` | `create` | `back/app/llm/chat_proxy/responses/compact.rs:46` |
| POST | `/api/profile/openai/responses/compact` | `app.llm` | `create` | `back/app/llm/chat_proxy/responses/compact.rs:50` |
| POST | `/api/llm/openai/responses` | `app.llm` | `create` | `back/app/llm/chat_proxy/responses.rs:17` |
| POST | `/api/profile/openai/responses` | `app.llm` | `create` | `back/app/llm/chat_proxy/responses.rs:21` |
| POST | `/api/llm/openai/chat/completions` | `app.llm` | `complete` | `back/app/llm/chat_proxy.rs:59` |
| POST | `/api/profile/openai/chat/completions` | `app.llm` | `complete` | `back/app/llm/chat_proxy.rs:63` |
| POST | `/api/profile/decisions` | `app.llm` | `decide` | `back/app/llm/decision_router.rs:37` |
| POST | `/api/llm/anthropic/v1/messages` | `app.llm` | `dispatch` | `back/app/llm/embedded_anthropic/gateway.rs:53` |
| POST | `/api/profile/anthropic/v1/messages` | `app.llm` | `dispatch` | `back/app/llm/embedded_anthropic/gateway.rs:54` |
| GET | `/api/llm/anthropic/v1/models` | `app.llm` | `dispatch` | `back/app/llm/embedded_anthropic/gateway.rs:59` |
| POST | `/api/llm/anthropic/v1/messages/count_tokens` | `app.llm` | `dispatch` | `back/app/llm/embedded_anthropic/gateway.rs:60` |
| POST | `/api/profile/anthropic/v1/messages/count_tokens` | `app.llm` | `dispatch` | `back/app/llm/embedded_anthropic/gateway.rs:64` |
| POST | `/api/profile/openai/embeddings` | `app.llm` | `embeddings` | `back/app/llm/embedding_router.rs:39` |
| GET | `/api/llm/openai/inferences/{id}` | `app.llm` | `read` | `back/app/llm/inference_router.rs:49` |
| GET | `/api/llm/openai/inferences/{id}/events` | `app.llm` | `events` | `back/app/llm/inference_router.rs:50` |
| POST | `/api/llm/openai/inferences` | `app.llm` | `create` | `back/app/llm/inference_router.rs:55` |
| POST | `/api/llm/openai/inferences/{id}/commands` | `app.llm` | `command` | `back/app/llm/inference_router.rs:59` |
| POST | `/api/llm/me/transcription` | `app.llm` | `transcription` | `back/app/llm/personal_audio.rs:51` |
| POST | `/api/llm/me/speech` | `app.llm` | `speech` | `back/app/llm/personal_audio.rs:55` |
| GET | `/api/llm/me/preferences` | `app.llm` | `own_preferences` | `back/app/llm/personal_preferences.rs:179` |
| PUT | `/api/llm/me/preferences` | `app.llm` | `save_own` | `back/app/llm/personal_preferences.rs:179` |
| GET | `/api/llm/me/options` | `app.llm` | `options` | `back/app/llm/personal_preferences.rs:183` |
| GET | `/api/llm/me/native-voices` | `app.llm` | `native_voices` | `back/app/llm/personal_preferences.rs:184` |
| GET | `/api/llm/users/{id}/preferences` | `app.llm` | `user_preferences` | `back/app/llm/personal_preferences.rs:185` |
| PUT | `/api/llm/users/{id}/preferences` | `app.llm` | `save_user` | `back/app/llm/personal_preferences.rs:185` |
| GET | `/api/profile/models` | `app.llm` | `selectors` | `back/app/llm/profile_admin.rs:34` |
| GET | `/api/profile/openai/models` | `app.llm` | `openai_selectors` | `back/app/llm/profile_admin.rs:35` |
| GET | `/api/llm/openai/models` | `app.llm` | `openai_models` | `back/app/llm/profile_admin.rs:36` |
| GET | `/api/profile/anthropic/v1/models` | `app.llm` | `super::chat_proxy::anthropic::profile_models` | `back/app/llm/profile_admin.rs:37` |
| GET | `/api/llm-profiles` | `app.llm` | `list` | `back/app/llm/profile_admin.rs:41` |
| POST | `/api/llm-profiles` | `app.llm` | `create` | `back/app/llm/profile_admin.rs:41` |
| PUT | `/api/llm-profiles/default-fallback` | `app.llm` | `set_fallback` | `back/app/llm/profile_admin.rs:42` |
| GET | `/api/llm-profiles/{id}` | `app.llm` | `read` | `back/app/llm/profile_admin.rs:43` |
| PUT | `/api/llm-profiles/{id}` | `app.llm` | `update` | `back/app/llm/profile_admin.rs:43` |
| DELETE | `/api/llm-profiles/{id}` | `app.llm` | `remove` | `back/app/llm/profile_admin.rs:43` |
| POST | `/api/llm-profiles/{id}/use` | `app.llm` | `activate` | `back/app/llm/profile_admin.rs:47` |
| GET | `/{*path}` | `app.llm` | `catalog` | `back/app/llm/provider_resources.rs:937` |
| GET | `/compatibility/v1/models` | `app.llm` | `catalog` | `back/app/llm/provider_resources.rs:1005` |
| PUT | `/api/llm-providers/catalog/openai-chatgpt/concurrency` | `app.llm` | `set_capacity` | `back/app/llm/provider_router.rs:48` |
| GET | `/api/llm/me/chatgpt` | `app.llm` | `personal_chatgpt` | `back/app/llm/provider_router.rs:52` |
| PUT | `/api/llm/me/chatgpt` | `app.llm` | `set_consent` | `back/app/llm/provider_router.rs:52` |
| GET | `/api/llm-providers/catalog` | `app.llm` | `catalog` | `back/app/llm/provider_router.rs:114` |
| GET | `/api/llm-providers` | `app.llm` | `providers` | `back/app/llm/provider_router.rs:115` |
| POST | `/api/llm-providers` | `app.llm` | `create_provider` | `back/app/llm/provider_router.rs:115` |
| PUT | `/api/llm-providers/catalog/{code}` | `app.llm` | `configure` | `back/app/llm/provider_router.rs:116` |
| GET | `/api/llm-providers/catalog/{code}/resources` | `app.llm` | `catalog_resources` | `back/app/llm/provider_router.rs:117` |
| POST | `/api/llm-providers/fetch-pricing` | `app.llm` | `fetch_pricing` | `back/app/llm/provider_router.rs:121` |
| POST | `/api/llm-providers/test` | `app.llm` | `test_connection` | `back/app/llm/provider_router.rs:122` |
| GET | `/api/llm-providers/{id}/quota` | `app.llm` | `quota::read` | `back/app/llm/provider_router.rs:123` |
| DELETE | `/api/llm-providers/{id}/oauth` | `app.llm` | `disconnect` | `back/app/llm/provider_router.rs:124` |
| POST | `/api/llm-providers/{id}/models/pull` | `app.llm` | `pull_model` | `back/app/llm/provider_router.rs:128` |
| POST | `/api/llm-providers/{id}/models/delete` | `app.llm` | `remove_model` | `back/app/llm/provider_router.rs:129` |
| GET | `/api/llm-providers/{id}/models` | `app.llm` | `upstream_models` | `back/app/llm/provider_router.rs:130` |
| GET | `/api/llm-providers/{id}/resources` | `app.llm` | `upstream_resources` | `back/app/llm/provider_router.rs:131` |
| GET | `/api/llm-providers/{id}/transcription-models` | `app.llm` | `transcription_models` | `back/app/llm/provider_router.rs:132` |
| GET | `/api/llm-providers/{id}` | `app.llm` | `provider` | `back/app/llm/provider_router.rs:136` |
| PUT | `/api/llm-providers/{id}` | `app.llm` | `update_provider` | `back/app/llm/provider_router.rs:136` |
| DELETE | `/api/llm-providers/{id}` | `app.llm` | `delete_provider` | `back/app/llm/provider_router.rs:136` |
| GET | `/api/llm-providers/llms` | `app.llm` | `models` | `back/app/llm/provider_router.rs:140` |
| POST | `/api/llm-providers/llms` | `app.llm` | `create_model` | `back/app/llm/provider_router.rs:140` |
| GET | `/api/llm-providers/llms/{id}` | `app.llm` | `model` | `back/app/llm/provider_router.rs:141` |
| PUT | `/api/llm-providers/llms/{id}` | `app.llm` | `update_model` | `back/app/llm/provider_router.rs:141` |
| DELETE | `/api/llm-providers/llms/{id}` | `app.llm` | `delete_model` | `back/app/llm/provider_router.rs:141` |
| POST | `/api/llm-providers/{id}/oauth/device` | `app.llm` | `start_device` | `back/app/llm/provider_router.rs:145` |
| POST | `/api/llm-providers/{id}/oauth/device/poll` | `app.llm` | `poll_device` | `back/app/llm/provider_router.rs:146` |
| GET | `/api/llm/openai/runs/{id}/usage` | `app.llm` | `usage` | `back/app/llm/run_usage.rs:85` |
| GET | `/api/agents/{id}/mcp-tokens` | `app.mcp` | `list` | `back/app/mcp/tokens.rs:21` |
| POST | `/api/agents/{id}/mcp-tokens` | `app.mcp` | `create` | `back/app/mcp/tokens.rs:21` |
| PUT | `/api/agents/{id}/mcp-tokens/{token_id}` | `app.mcp` | `update` | `back/app/mcp/tokens.rs:22` |
| DELETE | `/api/agents/{id}/mcp-tokens/{token_id}` | `app.mcp` | `remove` | `back/app/mcp/tokens.rs:22` |
| POST | `/api/mcp/{agent_code}` | `app.mcp` | `exchange` | `back/app/mcp/transport.rs:43` |
| GET | `/api/mcp/{agent_code}` | `app.mcp` | `no_stream` | `back/app/mcp/transport.rs:43` |
| DELETE | `/api/mcp/{agent_code}` | `app.mcp` | `no_stream` | `back/app/mcp/transport.rs:43` |
| GET | `/api/memory/agenda` | `app.memory` | `read` | `back/app/memory/browse/agenda/http.rs:31` |
| POST | `/api/memory/browse` | `app.memory` | `browse` | `back/app/memory/browse.rs:53` |
| POST | `/api/memory/findings/{finding_id}/dismiss` | `app.memory` | `dismiss` | `back/app/memory/finding_router.rs:20` |
| POST | `/api/memory/findings/{finding_id}/apply` | `app.memory` | `apply::handle` | `back/app/memory/finding_router.rs:24` |
| POST | `/api/memory/graph/expand` | `app.memory` | `expand` | `back/app/memory/graph_expand.rs:22` |
| POST | `/api/memory/graph/roots` | `app.memory` | `roots` | `back/app/memory/graph_roots.rs:28` |
| POST | `/api/memory/graph/state/read` | `app.memory` | `read` | `back/app/memory/graph_state.rs:31` |
| POST | `/api/memory/graph/state` | `app.memory` | `write` | `back/app/memory/graph_state.rs:32` |
| POST | `/api/memory/items` | `app.memory` | `create` | `back/app/memory/item_router.rs:41` |
| GET | `/api/memory/items/{id}/revisions` | `app.memory` | `history` | `back/app/memory/item_router.rs:42` |
| GET | `/api/memory/items/{id}` | `app.memory` | `detail` | `back/app/memory/item_router.rs:43` |
| PUT | `/api/memory/items/{id}` | `app.memory` | `replace` | `back/app/memory/item_router.rs:43` |
| DELETE | `/api/memory/items/{id}` | `app.memory` | `forget::handle` | `back/app/memory/item_router.rs:43` |
| GET | `/api/memory/items/{id}/links` | `app.memory` | `links` | `back/app/memory/item_router.rs:44` |
| GET | `/api/memory/recent` | `app.memory` | `recent::read` | `back/app/memory/library_state.rs:37` |
| GET | `/api/memory/temporal/defaults` | `app.memory` | `temporal_defaults` | `back/app/memory/library_state.rs:38` |
| GET | `/api/memory/findings` | `app.memory` | `findings` | `back/app/memory/library_state.rs:39` |
| GET | `/api/memory/filter-options` | `app.memory` | `filter_options` | `back/app/memory/library_state.rs:40` |
| GET | `/api/memory/retention/preview` | `app.memory` | `retention_preview` | `back/app/memory/library_state.rs:41` |
| GET | `/api/memory/link-reconciliation` | `app.memory` | `link_reconciliation` | `back/app/memory/library_state.rs:42` |
| GET | `/api/memory/duplicates/preview` | `app.memory` | `duplicate_preview` | `back/app/memory/library_state.rs:43` |
| POST | `/api/memory/link-reconciliation` | `app.memory` | `launch` | `back/app/memory/link_reconciliation.rs:21` |
| POST | `/api/memory/links` | `app.memory` | `create` | `back/app/memory/link_router.rs:34` |
| GET | `/api/memory/metrics` | `app.memory` | `read` | `back/app/memory/metrics.rs:20` |
| POST | `/api/memory/search` | `app.memory` | `search` | `back/app/memory/router.rs:30` |
| POST | `/api/memory/recall` | `app.memory` | `search` | `back/app/memory/router.rs:31` |
| PUT | `/api/messenger/permissions/{id}` | `app.messenger` | `change` | `back/app/messenger/router/decisions.rs:16` |
| DELETE | `/api/messenger/permissions/{id}` | `app.messenger` | `revoke` | `back/app/messenger/router/decisions.rs:16` |
| POST | `/api/messenger/permissions/{id}/answer` | `app.messenger` | `answer` | `back/app/messenger/router/decisions.rs:20` |
| POST | `/api/messenger/configuration/test` | `app.messenger` | `test` | `back/app/messenger/router.rs:26` |
| GET | `/api/messenger/bridges` | `app.messenger` | `bridges` | `back/app/messenger/router.rs:30` |
| GET | `/api/messenger/channels` | `app.messenger` | `channels` | `back/app/messenger/router.rs:31` |
| GET | `/api/messenger/users` | `app.messenger` | `users` | `back/app/messenger/router.rs:32` |
| GET | `/api/messenger/permissions` | `app.messenger` | `permissions` | `back/app/messenger/router.rs:33` |
| POST | `/api/multimedia/callback/{run}/{token}` | `app.multimedia` | `callback` | `back/app/multimedia/router.rs:23` |
| GET | `/api/multimedia/runs/{run}/deliveries` | `app.multimedia` | `deliveries` | `back/app/multimedia/router.rs:24` |
| POST | `/api/multimedia/runs/{run}/deliveries/{receipt}/resolve` | `app.multimedia` | `resolve` | `back/app/multimedia/router.rs:25` |
| GET | `/api/onboarding/overview` | `app.onboarding` | `get_overview` | `back/app/onboarding/router.rs:10` |
| GET | `/api/plugins` | `app.plugin` | `inventory` | `back/app/plugin/router.rs:36` |
| GET | `/api/plugins/catalog` | `app.plugin` | `catalogue` | `back/app/plugin/router.rs:37` |
| GET | `/api/plugins/catalog/{digest}` | `app.plugin` | `download` | `back/app/plugin/router.rs:38` |
| GET | `/api/plugins/{code}` | `app.plugin` | `detail` | `back/app/plugin/router.rs:39` |
| POST | `/api/plugins/preview` | `app.plugin` | `preview` | `back/app/plugin/router.rs:40` |
| POST | `/api/plugins/install` | `app.plugin` | `install` | `back/app/plugin/router.rs:41` |
| POST | `/api/plugins/{code}/{version}/{operation}` | `app.plugin` | `change` | `back/app/plugin/router.rs:42` |
| GET | `/api/plugins/{code}/templates/{template_code}` | `app.plugin` | `template` | `back/app/plugin/router.rs:383` |
| GET | `/api/plugins/assets/{digest}/{filename}` | `app.plugin` | `asset` | `back/app/plugin/router.rs:387` |
| POST | `/api/plugin-samples/provider/v1/chat/completions` | `app.plugin` | `completion` | `back/app/plugin/samples.rs:146` |
| POST | `/api/plugin-samples/mcp/` | `app.plugin` | `mcp` | `back/app/plugin/samples.rs:150` |
| POST | `/api/processes/internal/call-targets` | `app.process` | `list` | `back/app/process/call_targets.rs:26` |
| GET | `/api/processes/catalogue` | `app.process` | `list` | `back/app/process/catalogue.rs:21` |
| GET | `/api/processes/internal/runs/{id}/children` | `app.process` | `children` | `back/app/process/children.rs:24` |
| PATCH | `/api/processes/internal/definitions/{code}/collaborations/{identity}` | `app.process` | `edit::save` | `back/app/process/collaborations.rs:104` |
| GET | `/api/processes/internal/definitions/{code}/collaborations` | `app.process` | `read` | `back/app/process/collaborations.rs:120` |
| POST | `/api/processes/internal/definitions/{code}/archive` | `app.process` | `archive` | `back/app/process/definition_archive.rs:31` |
| POST | `/api/processes/internal/definitions/{code}/restore` | `app.process` | `restore` | `back/app/process/definition_archive.rs:35` |
| GET | `/api/processes/internal/definitions/{code}` | `app.process` | `read` | `back/app/process/definition_detail.rs:23` |
| GET | `/api/processes/internal/definitions/{code}/history` | `app.process` | `history` | `back/app/process/definition_history.rs:25` |
| GET | `/api/processes/internal/definitions/{code}/history/{revision}` | `app.process` | `detail` | `back/app/process/definition_history.rs:29` |
| GET | `/api/processes/internal/definitions` | `app.process` | `list` | `back/app/process/definition_list.rs:21` |
| DELETE | `/api/processes/internal/definitions/{code}/history/{revision}` | `app.process` | `delete_revision` | `back/app/process/definition_maintenance.rs:18` |
| PATCH | `/api/processes/internal/definitions/{code}/owner` | `app.process` | `transfer` | `back/app/process/definition_owner.rs:21` |
| POST | `/api/processes/internal/validate` | `app.process` | `validate` | `back/app/process/definition_validation.rs:30` |
| POST | `/api/processes/internal/definitions` | `app.process` | `create` | `back/app/process/definition_write.rs:30` |
| PUT | `/api/processes/internal/definitions/{code}` | `app.process` | `update` | `back/app/process/definition_write.rs:31` |
| GET | `/api/processes/services` | `app.process` | `services` | `back/app/process/engine_services.rs:28` |
| GET | `/api/processes/services/{service_code}/health` | `app.process` | `health` | `back/app/process/engine_services.rs:29` |
| GET | `/api/processes/runs/{id}/export` | `app.process` | `export` | `back/app/process/export.rs:26` |
| POST | `/api/processes/runs` | `app.process` | `create` | `back/app/process/external_admission.rs:35` |
| POST | `/api/processes/runs/{run_id}/retry` | `app.process` | `retry::retry` | `back/app/process/external_admission.rs:36` |
| POST | `/api/processes/runs/{id}/events` | `app.process` | `receive` | `back/app/process/external_callback.rs:33` |
| POST | `/api/processes/runs/{id}/cancel` | `app.process` | `cancel` | `back/app/process/external_cancel.rs:33` |
| GET | `/api/processes/definitions` | `app.process` | `list` | `back/app/process/external_definitions.rs:26` |
| GET | `/api/processes/definitions/{process_id}` | `app.process` | `detail` | `back/app/process/external_definitions.rs:27` |
| POST | `/api/processes/definitions/sync` | `app.process` | `sync` | `back/app/process/external_discovery.rs:50` |
| POST | `/api/processes/definitions` | `app.process` | `create` | `back/app/process/external_edits.rs:28` |
| PUT | `/api/processes/definitions/{process_id}` | `app.process` | `update` | `back/app/process/external_edits.rs:29` |
| DELETE | `/api/processes/definitions/{process_id}` | `app.process` | `remove` | `back/app/process/external_edits.rs:29` |
| POST | `/api/processes/runs/{id}/refresh` | `app.process` | `refresh` | `back/app/process/external_refresh.rs:34` |
| POST | `/api/processes/workflows/{workflow_id}/runs/{engine_run_id}/sync` | `app.process` | `sync` | `back/app/process/external_sync.rs:24` |
| GET | `/api/processes/internal/runs/{id}/activities/{node}` | `app.process` | `occurrences` | `back/app/process/internal_activities.rs:19` |
| GET | `/api/processes/internal/runs/{id}/files/{file_id}` | `app.process` | `download` | `back/app/process/internal_files.rs:37` |
| PATCH | `/api/processes/internal/runs/{id}/files/{file_id}` | `app.process` | `rename` | `back/app/process/internal_files.rs:37` |
| GET | `/api/processes/internal/runs/{id}/metrics` | `app.process` | `metrics` | `back/app/process/internal_metrics.rs:28` |
| GET | `/api/processes/internal/runs/{id}/nodes/{node}` | `app.process` | `inspect` | `back/app/process/internal_nodes.rs:30` |
| GET | `/api/processes/metrics` | `app.process` | `read` | `back/app/process/metrics.rs:171` |
| POST | `/api/processes/internal/definitions/{code}/runs` | `app.process` | `launch` | `back/app/process/native_launch.rs:59` |
| POST | `/api/processes/internal/runs/{identity}/retry` | `app.process` | `retry` | `back/app/process/native_retry.rs:23` |
| GET | `/api/processes/operations` | `app.process` | `operations` | `back/app/process/operations.rs:25` |
| GET | `/api/processes/internal/agents` | `app.process` | `agents` | `back/app/process/people.rs:34` |
| GET | `/api/processes/internal/humans` | `app.process` | `humans` | `back/app/process/people.rs:35` |
| GET | `/api/processes/internal/runs/{id}/inputs/provenance` | `app.process` | `read` | `back/app/process/provenance.rs:29` |
| GET | `/api/processes/internal/resource-preview` | `app.process` | `read` | `back/app/process/resource_options/preview.rs:8` |
| GET | `/api/processes/internal/resource-options` | `app.process` | `search` | `back/app/process/resource_options.rs:28` |
| GET | `/api/processes/retention/preview` | `app.process` | `preview` | `back/app/process/retention.rs:23` |
| DELETE | `/api/processes/runs/{id}` | `app.process` | `remove` | `back/app/process/run_delete.rs:30` |
| GET | `/api/processes/runs/{id}/files/{file_id}` | `app.process` | `download` | `back/app/process/run_download.rs:36` |
| POST | `/api/processes/internal/runs/{id}/events` | `app.process` | `signal` | `back/app/process/run_events.rs:27` |
| POST | `/api/processes/internal/runs/{id}/inputs/{name}/file` | `app.process` | `upload` | `back/app/process/run_inputs/upload.rs:17` |
| PATCH | `/api/processes/internal/runs/{id}/inputs` | `app.process` | `contribute` | `back/app/process/run_inputs.rs:34` |
| GET | `/api/processes/internal/runs` | `app.process` | `list` | `back/app/process/run_list.rs:20` |
| POST | `/api/processes/runs/{run_id}/analyze` | `app.process` | `analyze` | `back/app/process/run_router/analysis.rs:8` |
| GET | `/api/processes/runs` | `app.process` | `list::read` | `back/app/process/run_router.rs:33` |
| GET | `/api/processes/runs/{id}` | `app.process` | `detail` | `back/app/process/run_router.rs:34` |
| POST | `/api/processes/internal/runs/{id}/control` | `app.process` | `control` | `back/app/process/scheduled_control.rs:34` |
| POST | `/api/processes/internal/runs/{id}/cancel` | `app.process` | `cancel` | `back/app/process/scheduled_control.rs:35` |
| GET | `/api/processes/internal/decision-models` | `app.process` | `decision_models` | `back/app/process/scheduled_run_router.rs:38` |
| GET | `/api/processes/internal/llm-profiles` | `app.process` | `llm_profiles` | `back/app/process/scheduled_run_router.rs:42` |
| GET | `/api/processes/internal/runs/{id}` | `app.process` | `inspect` | `back/app/process/scheduled_run_router.rs:47` |
| GET | `/sharing-options` | `app.process` | `options::preview` | `back/app/process/sharing_router.rs:33` |
| GET | `/owner-options` | `app.process` | `options::owners` | `back/app/process/sharing_router.rs:34` |
| POST | `/api/processes/internal/simulate` | `app.process` | `compare` | `back/app/process/simulation.rs:34` |
| GET | `/api/processes/internal/runs/{id}/variables/thumbnail` | `app.process` | `thumbnail` | `back/app/process/variable_content.rs:40` |
| GET | `/api/processes/internal/runs/{id}/variables/history` | `app.process` | `history` | `back/app/process/variable_history.rs:24` |
| GET | `/api/project/attachments/{file}` | `app.project` | `resolve` | `back/app/project/attachments.rs:19` |
| GET | `/api/project/{task}/attachments/{file}` | `app.project` | `download` | `back/app/project/attachments.rs:20` |
| GET | `/api/project/{task}/attachments/{file}/insights` | `app.project` | `insights` | `back/app/project/attachments.rs:21` |
| POST | `/api/project/{task}/uploads/{action}` | `app.project` | `upload` | `back/app/project/attachments.rs:22` |
| POST | `/api/project/{action}` | `app.project` | `call` | `back/app/project/router.rs:12` |
| GET | `/api/services` | `app.services` | `list` | `back/app/services/administration.rs:34` |
| POST | `/api/services` | `app.services` | `create` | `back/app/services/administration.rs:34` |
| GET | `/api/services/catalog` | `app.services` | `catalogue::read` | `back/app/services/administration.rs:35` |
| GET | `/api/services/{id}/deletion-impact` | `app.services` | `deletion::impact` | `back/app/services/administration.rs:36` |
| POST | `/api/services/catalog/refresh` | `app.services` | `catalogue::refresh` | `back/app/services/administration.rs:37` |
| GET | `/api/services/{id}/export` | `app.services` | `exchange::export` | `back/app/services/administration.rs:41` |
| POST | `/api/services/import` | `app.services` | `exchange::import` | `back/app/services/administration.rs:42` |
| GET | `/api/services/{id}` | `app.services` | `detail` | `back/app/services/administration.rs:46` |
| PUT | `/api/services/{id}` | `app.services` | `update` | `back/app/services/administration.rs:46` |
| DELETE | `/api/services/{id}` | `app.services` | `deletion::remove` | `back/app/services/administration.rs:46` |
| GET | `/api/services/{id}/global-params` | `app.services` | `read_globals` | `back/app/services/administration.rs:50` |
| PUT | `/api/services/{id}/global-params` | `app.services` | `write_globals` | `back/app/services/administration.rs:50` |
| GET | `/api/services/capabilities` | `app.services` | `list` | `back/app/services/agent_capabilities.rs:16` |
| GET | `/api/services/action-authorizations/{id}` | `app.services` | `decision::detail` | `back/app/services/authorization_read_router/coexist.rs:11` |
| POST | `/api/services/action-authorizations/{id}/answer` | `app.services` | `decision::answer` | `back/app/services/authorization_read_router/coexist.rs:15` |
| GET | `/api/services/action-authorizations` | `app.services` | `list` | `back/app/services/authorization_read_router/coexist.rs:19` |
| POST | `/api/services/action-authorizations/{id}/cancel` | `app.services` | `cancel` | `back/app/services/authorization_read_router/coexist.rs:20` |
| GET | `/api/services/action-authorizations` | `app.services` | `list` | `back/app/services/authorization_read_router.rs:43` |
| GET | `/api/services/action-authorizations/{id}` | `app.services` | `detail` | `back/app/services/authorization_read_router.rs:44` |
| POST | `/api/services/action-authorizations/{id}/answer` | `app.services` | `answer` | `back/app/services/authorization_read_router.rs:45` |
| POST | `/api/services/action-authorizations/{id}/cancel` | `app.services` | `cancel` | `back/app/services/authorization_read_router.rs:49` |
| GET | `/ws/desktop-vnc` | `app.services` | `socket::upgrade` | `back/app/services/desktop_mcp/mod.rs:31` |
| POST | `/api/services/desktop-mcp` | `app.services` | `register::register` | `back/app/services/desktop_mcp/mod.rs:32` |
| POST | `/api/services/desktop-mcp/{id}/poll` | `app.services` | `poll` | `back/app/services/desktop_mcp/mod.rs:33` |
| POST | `/api/services/desktop-mcp/{id}/complete` | `app.services` | `complete` | `back/app/services/desktop_mcp/mod.rs:34` |
| POST | `/api/services/desktop-mcp/{id}/mcp` | `app.services` | `mcp` | `back/app/services/desktop_mcp/mod.rs:35` |
| DELETE | `/api/services/desktop-mcp/{id}/mcp` | `app.services` | `mcp` | `back/app/services/desktop_mcp/mod.rs:35` |
| GET | `/api/services/tool-inventory` | `app.services` | `inventory` | `back/app/services/inventory_router.rs:100` |
| GET | `/api/services/agents/{agent}/mcp-tools` | `app.services` | `agent_tools::catalog` | `back/app/services/inventory_router.rs:101` |
| GET | `/api/services/{id}/conversation-tools` | `app.services` | `conversation::read_catalog` | `back/app/services/inventory_router.rs:105` |
| PATCH | `/api/services/{id}/conversation-tools` | `app.services` | `conversation::update` | `back/app/services/inventory_router.rs:105` |
| POST | `/api/services/{id}/conversation-tools/discover` | `app.services` | `conversation::discover` | `back/app/services/inventory_router.rs:109` |
| GET | `/api/services/agents/{agent}/permissions` | `app.services` | `permissions::catalog` | `back/app/services/inventory_router.rs:113` |
| POST | `/api/services/mcp-candidates` | `app.services` | `candidates::prepare` | `back/app/services/mcp_preview/mod.rs:34` |
| POST | `/api/services/test-mcp` | `app.services` | `test` | `back/app/services/mcp_preview/mod.rs:35` |
| POST | `/api/services/runtime-authorizations` | `app.services` | `request` | `back/app/services/runtime_authorizations.rs:29` |
| GET | `/api/services/runtime-authorizations/context` | `app.services` | `context` | `back/app/services/runtime_authorizations.rs:30` |
| GET | `/api/services/runtime-authorizations/{id}` | `app.services` | `status` | `back/app/services/runtime_authorizations.rs:31` |
| POST | `/api/services/runtime-authorizations/receipt` | `app.services` | `receipt` | `back/app/services/runtime_authorizations.rs:32` |
| POST | `/api/services/runtime-authorizations` | `app.services` | `propose` | `back/app/services/runtime_authorizations.rs:42` |
| GET | `/api/services/runtime-authorizations/context` | `app.services` | `journal_context` | `back/app/services/runtime_authorizations.rs:43` |
| GET | `/api/services/runtime-authorizations/{id}` | `app.services` | `journal_status` | `back/app/services/runtime_authorizations.rs:47` |
| POST | `/api/services/runtime-authorizations/receipt` | `app.services` | `journal_receipt` | `back/app/services/runtime_authorizations.rs:51` |
| GET | `/api/services/action-authorizations/runtime-permissions` | `app.services` | `list` | `back/app/services/runtime_permissions.rs:30` |
| DELETE | `/api/services/action-authorizations/runtime-permissions/{id}` | `app.services` | `revoke` | `back/app/services/runtime_permissions.rs:34` |
| GET | `/api/services/action-authorizations/runtime-policies` | `app.services` | `policies` | `back/app/services/runtime_permissions.rs:38` |
| PUT | `/api/services/action-authorizations/runtime-policies` | `app.services` | `update` | `back/app/services/runtime_permissions.rs:38` |
| POST | `/api/skills/{id}/release-ownership` | `app.skill` | `release` | `back/app/skill/router/ownership.rs:8` |
| POST | `/api/skills/{id}/assign-ownership` | `app.skill` | `assign` | `back/app/skill/router/ownership.rs:9` |
| POST | `/api/skills/personal/{id}/owner` | `app.skill` | `transfer` | `back/app/skill/router/ownership.rs:10` |
| GET | `/api/skills/personal` | `app.skill` | `list` | `back/app/skill/router/personal.rs:6` |
| GET | `/api/skills/personal/{id}` | `app.skill` | `detail` | `back/app/skill/router/personal.rs:7` |
| PUT | `/api/skills/personal/{id}` | `app.skill` | `rename` | `back/app/skill/router/personal.rs:7` |
| DELETE | `/api/skills/personal/{id}` | `app.skill` | `remove` | `back/app/skill/router/personal.rs:7` |
| GET | `/api/skills/personal/{id}/content` | `app.skill` | `read` | `back/app/skill/router/personal.rs:11` |
| PUT | `/api/skills/personal/{id}/content` | `app.skill` | `write` | `back/app/skill/router/personal.rs:11` |
| PUT | `/api/skills/personal/{id}/enabled` | `app.skill` | `enable` | `back/app/skill/router/personal.rs:12` |
| GET | `/api/skills/authorizations` | `app.skill` | `matrix` | `back/app/skill/router/policy.rs:10` |
| PUT | `/api/skills/{id}/authorization/global` | `app.skill` | `set_global` | `back/app/skill/router/policy.rs:11` |
| PUT | `/api/skills/{id}/authorization/agents/{agent}` | `app.skill` | `set_agent` | `back/app/skill/router/policy.rs:15` |
| GET | `/api/skills/categories` | `app.skill` | `categories` | `back/app/skill/router/policy.rs:19` |
| POST | `/api/skills/categories` | `app.skill` | `create_category` | `back/app/skill/router/policy.rs:19` |
| PUT | `/api/skills/categories/{id}` | `app.skill` | `rename_category` | `back/app/skill/router/policy.rs:23` |
| DELETE | `/api/skills/categories/{id}` | `app.skill` | `delete_category` | `back/app/skill/router/policy.rs:23` |
| PUT | `/api/skills/categories/{id}/authorization/agents/{agent}` | `app.skill` | `set_category_for_agent` | `back/app/skill/router/policy.rs:27` |
| PUT | `/api/skills/{id}/category` | `app.skill` | `assign_category` | `back/app/skill/router/policy.rs:31` |
| POST | `/api/services/{id}/generate-skill` | `app.skill` | `generation::request` | `back/app/skill/router.rs:34` |
| GET | `/api/skills` | `app.skill` | `list` | `back/app/skill/router.rs:42` |
| POST | `/api/skills` | `app.skill` | `create` | `back/app/skill/router.rs:42` |
| POST | `/api/skills/import` | `app.skill` | `import` | `back/app/skill/router.rs:43` |
| POST | `/api/skills/rescan` | `app.skill` | `rescan` | `back/app/skill/router.rs:44` |
| GET | `/api/skills/agents` | `app.skill` | `agents` | `back/app/skill/router.rs:45` |
| GET | `/api/skills/{id}` | `app.skill` | `detail` | `back/app/skill/router.rs:46` |
| PUT | `/api/skills/{id}` | `app.skill` | `update` | `back/app/skill/router.rs:46` |
| DELETE | `/api/skills/{id}` | `app.skill` | `remove` | `back/app/skill/router.rs:46` |
| GET | `/api/skills/{id}/files` | `app.skill` | `files` | `back/app/skill/router.rs:47` |
| GET | `/api/skills/{id}/content` | `app.skill` | `content` | `back/app/skill/router.rs:48` |
| GET | `/api/skills/{id}/file` | `app.skill` | `download_file` | `back/app/skill/router.rs:49` |
| GET | `/api/skills/{id}/download` | `app.skill` | `download` | `back/app/skill/router.rs:50` |
| PUT | `/api/skills/{id}/enabled` | `app.skill` | `enable` | `back/app/skill/router.rs:51` |
| GET | `/api/topics` | `app.topic` | `topic_page` | `back/app/topic/router.rs:55` |
| POST | `/api/topics` | `app.topic` | `create_topic` | `back/app/topic/router.rs:55` |
| GET | `/api/topics/refs` | `app.topic` | `topic_refs` | `back/app/topic/router.rs:56` |
| GET | `/api/topics/keywords` | `app.topic` | `topic_keywords` | `back/app/topic/router.rs:57` |
| GET | `/api/topics/conversation` | `app.topic` | `conversation_topics` | `back/app/topic/router.rs:58` |
| GET | `/api/topics/document-library` | `app.topic` | `document_library` | `back/app/topic/router.rs:59` |
| GET | `/api/topics/{id}/content` | `app.topic` | `topic_content` | `back/app/topic/router.rs:60` |
| GET | `/api/topics/{id}/memories` | `app.topic` | `topic_memories` | `back/app/topic/router.rs:61` |
| POST | `/api/topics/{id}/split` | `app.topic` | `split_topic` | `back/app/topic/router.rs:62` |
| POST | `/api/topics/{id}/merge` | `app.topic` | `merge_topic` | `back/app/topic/router.rs:63` |
| GET | `/api/topics/{id}` | `app.topic` | `topic_detail` | `back/app/topic/router.rs:64` |
| PUT | `/api/topics/{id}` | `app.topic` | `update_topic` | `back/app/topic/router.rs:64` |
| DELETE | `/api/topics/{id}` | `app.topic` | `delete_topic` | `back/app/topic/router.rs:64` |
| PUT | `/api/topics/resources/{kind}/{id}` | `app.topic` | `assignment::change_resource` | `back/app/topic/router.rs:65` |
| POST | `/api/topics/documents/classification-batch` | `app.topic` | `assignment::move_documents` | `back/app/topic/router.rs:69` |
| PUT | `/api/topics/documents/{id}/classification` | `app.topic` | `assignment::move_document` | `back/app/topic/router.rs:73` |
| GET | `/api/voice/conversations` | `app.voice` | `conversations` | `back/app/voice/history.rs:42` |
| GET | `/api/voice/conversations/{conversation_id}` | `app.voice` | `conversation` | `back/app/voice/history.rs:43` |
| GET | `/api/voice/conversations/turns/{turn_id}` | `app.voice` | `turn` | `back/app/voice/history.rs:47` |
| DELETE | `/api/voice/conversations/turns/{turn_id}` | `app.voice` | `delete_turn` | `back/app/voice/history.rs:47` |
| POST | `/api/voice/conversations/turns/{turn_id}/force-hangup` | `app.voice` | `force_hangup` | `back/app/voice/history.rs:51` |
| GET | `/api/voice/conversations/turns/{turn_id}/dataset` | `app.voice` | `dataset` | `back/app/voice/history.rs:55` |
| PUT | `/api/voice/conversations/turns/{turn_id}/topic` | `app.voice` | `update_topic` | `back/app/voice/history.rs:59` |
| GET | `/api/voice/conversations/turns/{turn_id}/deletion` | `app.voice` | `deletion` | `back/app/voice/history.rs:63` |
| GET | `/api/work` | `app.work` | `list` | `back/app/work/native_router.rs:35` |
| GET | `/api/work/recent` | `app.work` | `recent` | `back/app/work/native_router.rs:36` |
| GET | `/api/work/active` | `app.work` | `active` | `back/app/work/native_router.rs:37` |
| GET | `/api/work/active-agents` | `app.work` | `active_agents` | `back/app/work/native_router.rs:38` |
| GET | `/api/work/{work_id}` | `app.work` | `read` | `back/app/work/native_router.rs:39` |
| GET | `/api/work/{work_id}/full` | `app.work` | `read` | `back/app/work/native_router.rs:40` |
| GET | `/api/work/{work_id}/children` | `app.work` | `children` | `back/app/work/native_router.rs:41` |
| GET | `/api/work/{work_id}/costs` | `app.work` | `costs` | `back/app/work/native_router.rs:42` |
| GET | `/api/work/{work_id}/budget` | `app.work` | `budget` | `back/app/work/native_router.rs:43` |
| DELETE | `/api/work/cleanup` | `app.work` | `cleanup` | `back/app/work/native_router.rs:44` |
| POST | `/api/work/{work_id}/restore` | `app.work` | `restore` | `back/app/work/native_router.rs:45` |
| POST | `/api/work` | `app.work` | `create` | `back/app/work/native_router.rs:46` |
| POST | `/api/work/activity` | `app.work` | `activity` | `back/app/work/native_router.rs:47` |
| PUT | `/api/work/{work_id}` | `app.work` | `update` | `back/app/work/native_router.rs:48` |
| DELETE | `/api/work/{work_id}` | `app.work` | `remove` | `back/app/work/native_router.rs:48` |
| POST | `/api/work/{work_id}/run` | `app.work` | `run` | `back/app/work/native_router.rs:49` |
| POST | `/api/work/{work_id}/pause` | `app.work` | `pause` | `back/app/work/native_router.rs:50` |
| POST | `/api/work/{work_id}/resume` | `app.work` | `run` | `back/app/work/native_router.rs:51` |
| POST | `/api/work/{work_id}/retry` | `app.work` | `retry` | `back/app/work/native_router.rs:52` |
| POST | `/api/work/{work_id}/recover-call` | `app.work` | `recover_call` | `back/app/work/native_router.rs:53` |
| POST | `/api/work/{work_id}/cancel` | `app.work` | `cancel` | `back/app/work/native_router.rs:54` |
| POST | `/api/work/{work_id}/force-terminate` | `app.work` | `force_terminate` | `back/app/work/native_router.rs:55` |
| POST | `/api/agent/openai/chat/completions` | `app.work` | `agent` | `back/app/work/native_text/openai.rs:25` |
| POST | `/api/janus/openai/chat/completions` | `app.work` | `janus` | `back/app/work/native_text/openai.rs:26` |
| POST | `/v1/music` | `bridge.elevenlabs` | `handler` | `back/bridge/elevenlabs/generation.rs:133` |
| GET | `/api/mail/browser/message` | `bridge.mail` | `message` | `back/bridge/mail/administration/access.rs:14` |
| POST | `/api/mail/inbound/{receipt_id}/admit` | `bridge.mail` | `admit` | `back/bridge/mail/admission.rs:33` |
| POST | `/api/mail/outbound/{delivery_id}/approve` | `bridge.mail` | `approve` | `back/bridge/mail/journal/outbound/review.rs:16` |
| POST | `/api/mail/outbound/{delivery_id}/reject` | `bridge.mail` | `reject` | `back/bridge/mail/journal/outbound/review.rs:17` |
| GET | `/api/mail/outbound` | `bridge.mail` | `list` | `back/bridge/mail/journal/outbound.rs:10` |
| GET | `/api/mail/outbound/agents` | `bridge.mail` | `agents` | `back/bridge/mail/journal/outbound.rs:11` |
| GET | `/api/mail/outbound/{delivery_id}` | `bridge.mail` | `detail` | `back/bridge/mail/journal/outbound.rs:12` |
| GET | `/api/mail/approvers` | `bridge.mail` | `approvers` | `back/bridge/mail/journal/outbound.rs:13` |
| GET | `/api/mail/status` | `bridge.mail` | `status` | `back/bridge/mail/journal.rs:54` |
| GET | `/api/mail/operations` | `bridge.mail` | `operations::list` | `back/bridge/mail/journal.rs:55` |
| GET | `/api/mail/inbound` | `bridge.mail` | `list` | `back/bridge/mail/journal.rs:56` |
| GET | `/api/mail/inbound/{receipt_id}` | `bridge.mail` | `detail` | `back/bridge/mail/journal.rs:57` |
| GET | `/api/connections/{id}/mail/drafts` | `bridge.mail` | `list` | `back/bridge/mail/personal/drafts.rs:11` |
| GET | `/api/connections/{id}/mail/drafts/{draft}` | `bridge.mail` | `detail` | `back/bridge/mail/personal/drafts.rs:12` |
| PATCH | `/api/connections/{id}/mail/drafts/{draft}` | `bridge.mail` | `cancel` | `back/bridge/mail/personal/drafts.rs:12` |
| PUT | `/api/connections/{id}/mail/drafts/{draft}` | `bridge.mail` | `save` | `back/bridge/mail/personal/drafts.rs:12` |
| DELETE | `/api/connections/{id}/mail/drafts/{draft}` | `bridge.mail` | `remove` | `back/bridge/mail/personal/drafts.rs:12` |
| GET | `/api/mail/accounts` | `bridge.mail` | `accounts::list` | `back/bridge/mail/personal.rs:38` |
| GET | `/api/connections/{id}/mail/preferences` | `bridge.mail` | `workspace::preferences` | `back/bridge/mail/personal.rs:40` |
| PUT | `/api/connections/{id}/mail/preferences` | `bridge.mail` | `workspace::save` | `back/bridge/mail/personal.rs:40` |
| GET | `/api/connections/{id}/mail/activity` | `bridge.mail` | `workspace::activity` | `back/bridge/mail/personal.rs:41` |
| POST | `/api/connections/{id}/mail/activity` | `bridge.mail` | `workspace::link` | `back/bridge/mail/personal.rs:41` |
| POST | `/api/connections/{id}/mail/folders` | `bridge.mail` | `folders::change` | `back/bridge/mail/personal.rs:42` |
| GET | `/api/connections/{id}/mail` | `bridge.mail` | `read` | `back/bridge/mail/personal.rs:43` |
| PATCH | `/api/connections/{id}/mail` | `bridge.mail` | `change` | `back/bridge/mail/personal.rs:43` |
| GET | `/api/connections/{id}/mail/attachment/{reference}/{part}/{filename}` | `bridge.mail` | `attachment` | `back/bridge/mail/personal.rs:44` |
| POST | `/api/connections/{id}/mail/send` | `bridge.mail` | `submission::send` | `back/bridge/mail/personal.rs:48` |
| GET | `/api/n8n/settings` | `bridge.n8n` | `defaults` | `back/bridge/n8n/configuration.rs:87` |
| POST | `/api/n8n/test` | `bridge.n8n` | `probe` | `back/bridge/n8n/configuration.rs:88` |
| GET | `/ws/onebot/{platform}/{user_id}` | `bridge.one_bot` | `upgrade` | `back/bridge/one_bot/directory/transport.rs:33` |
| GET | `/api/whatsapp/webhook` | `bridge.whatsapp` | `global` | `back/bridge/whatsapp/verification.rs:21` |
| POST | `/api/whatsapp/webhook` | `bridge.whatsapp` | `super::receive::global` | `back/bridge/whatsapp/verification.rs:21` |
| GET | `/api/whatsapp/webhook/{service_id}` | `bridge.whatsapp` | `service` | `back/bridge/whatsapp/verification.rs:22` |
| POST | `/api/whatsapp/webhook/{service_id}` | `bridge.whatsapp` | `super::receive::service` | `back/bridge/whatsapp/verification.rs:22` |
| GET | `/api/authorize/users/{user_id}/assignments` | `core.authorize` | `list` | `back/core/authorize/account_assignments.rs:201` |
| GET | `/api/authorize/assignment-user-options` | `core.authorize` | `user_options` | `back/core/authorize/account_assignments.rs:202` |
| GET | `/api/authorize/assignments` | `core.authorize` | `list_all` | `back/core/authorize/account_assignments.rs:203` |
| PUT | `/api/authorize/assignments/{id}/default` | `core.authorize` | `set_default` | `back/core/authorize/account_assignments.rs:208` |
| POST | `/api/authorize/assignments` | `core.authorize` | `create` | `back/core/authorize/account_assignments.rs:209` |
| DELETE | `/api/authorize/assignments/{id}` | `core.authorize` | `remove` | `back/core/authorize/account_assignments.rs:210` |
| GET | `/api/authorize/privilege-lists` | `core.authorize` | `lists` | `back/core/authorize/catalogue_admin.rs:22` |
| POST | `/api/authorize/privileges` | `core.authorize` | `create_privilege` | `back/core/authorize/catalogue_admin.rs:27` |
| DELETE | `/api/authorize/privileges/{id}` | `core.authorize` | `delete_privilege` | `back/core/authorize/catalogue_admin.rs:28` |
| POST | `/api/authorize/roles` | `core.authorize` | `create_role` | `back/core/authorize/catalogue_admin.rs:29` |
| PUT | `/api/authorize/roles/{id}` | `core.authorize` | `update_role` | `back/core/authorize/catalogue_admin.rs:30` |
| DELETE | `/api/authorize/roles/{id}` | `core.authorize` | `delete_role` | `back/core/authorize/catalogue_admin.rs:30` |
| POST | `/api/authorize/roles/{id}/privileges` | `core.authorize` | `add_to_role` | `back/core/authorize/catalogue_admin.rs:34` |
| DELETE | `/api/authorize/roles/{id}/privileges` | `core.authorize` | `remove_from_role` | `back/core/authorize/catalogue_admin.rs:34` |
| POST | `/api/authorize/privilege-lists` | `core.authorize` | `create_list` | `back/core/authorize/catalogue_admin.rs:38` |
| PUT | `/api/authorize/privilege-lists/{id}` | `core.authorize` | `update_list` | `back/core/authorize/catalogue_admin.rs:42` |
| DELETE | `/api/authorize/privilege-lists/{id}` | `core.authorize` | `delete_list` | `back/core/authorize/catalogue_admin.rs:42` |
| POST | `/api/authorize/privilege-lists/{id}/privileges` | `core.authorize` | `add_to_list` | `back/core/authorize/catalogue_admin.rs:46` |
| DELETE | `/api/authorize/privilege-lists/{id}/privileges` | `core.authorize` | `remove_from_list` | `back/core/authorize/catalogue_admin.rs:46` |
| GET | `/api/authorize/my-privileges` | `core.authorize` | `my_privileges` | `back/core/authorize/mod.rs:378` |
| GET | `/api/authorize/privileges` | `core.authorize` | `list_privileges` | `back/core/authorize/mod.rs:383` |
| GET | `/api/authorize/role-options` | `core.authorize` | `role_options` | `back/core/authorize/mod.rs:384` |
| GET | `/api/authorize/roles` | `core.authorize` | `list_roles` | `back/core/authorize/mod.rs:385` |
| GET | `/api/authorize/roles/{id}` | `core.authorize` | `get_role` | `back/core/authorize/mod.rs:386` |
| GET | `/api/health` | `core.health` | `live` | `back/core/health.rs:291` |
| GET | `/api/health/live` | `core.health` | `live` | `back/core/health.rs:292` |
| GET | `/api/health/ready` | `core.health` | `ready` | `back/core/health.rs:293` |
| GET | `/api/documents/{id}` | `core.http` | `unexpected` | `back/core/http/openapi.rs:246` |
| GET | `/api/params` | `core.params` | `list` | `back/core/params/routes.rs:68` |
| PUT | `/api/params/{name}` | `core.params` | `update` | `back/core/params/routes.rs:69` |
| GET | `/api/teams` | `core.team` | `teams` | `back/core/team/user_memberships.rs:100` |
| POST | `/api/teams` | `core.team` | `administration::create_team` | `back/core/team/user_memberships.rs:100` |
| PUT | `/api/teams/{team}` | `core.team` | `administration::update_team` | `back/core/team/user_memberships.rs:101` |
| DELETE | `/api/teams/{team}` | `core.team` | `administration::archive_team` | `back/core/team/user_memberships.rs:101` |
| PUT | `/api/teams/{team}/position` | `core.team` | `administration::move_team` | `back/core/team/user_memberships.rs:105` |
| GET | `/api/teams/humans` | `core.team` | `human_search` | `back/core/team/user_memberships.rs:106` |
| GET | `/api/teams/human-selection` | `core.team` | `human_selection` | `back/core/team/user_memberships.rs:107` |
| GET | `/api/teams/{team}/humans` | `core.team` | `team_humans` | `back/core/team/user_memberships.rs:108` |
| PUT | `/api/teams/{team}/humans/{user}` | `core.team` | `change_membership` | `back/core/team/user_memberships.rs:109` |
| PUT | `/api/teams/{team}/manager` | `core.team` | `change_manager` | `back/core/team/user_memberships.rs:110` |
| GET | `/api/auth/users` | `core.user` | `list` | `back/core/user/accounts.rs:79` |
| GET | `/api/auth/users/{id}` | `core.user` | `read` | `back/core/user/accounts.rs:80` |
| POST | `/api/auth/register` | `core.user` | `register` | `back/core/user/accounts.rs:85` |
| PUT | `/api/auth/me` | `core.user` | `update_me` | `back/core/user/accounts.rs:86` |
| DELETE | `/api/auth/me` | `core.user` | `delete_me` | `back/core/user/accounts.rs:86` |
| POST | `/api/auth/users` | `core.user` | `create` | `back/core/user/accounts.rs:87` |
| PUT | `/api/auth/users/{id}` | `core.user` | `update` | `back/core/user/accounts.rs:88` |
| DELETE | `/api/auth/users/{id}` | `core.user` | `remove` | `back/core/user/accounts.rs:88` |
| GET | `/api/auth/avatars/{key}` | `core.user` | `avatar` | `back/core/user/avatars.rs:15` |
| POST | `/api/auth/me/avatar` | `core.user` | `upload` | `back/core/user/avatars.rs:16` |
| DELETE | `/api/auth/me/avatar` | `core.user` | `remove` | `back/core/user/avatars.rs:16` |
| POST | `/api/auth/invitations/accept` | `core.user` | `accept` | `back/core/user/invitations.rs:40` |
| POST | `/api/auth/users/{id}/invitation` | `core.user` | `resend` | `back/core/user/invitations.rs:42` |
| POST | `/api/auth/platform-smtp/test` | `core.user` | `smtp_test` | `back/core/user/invitations.rs:43` |
| POST | `/api/auth/login-json` | `core.user` | `login_json` | `back/core/user/login.rs:101` |
| POST | `/api/auth/login` | `core.user` | `login_form` | `back/core/user/login.rs:102` |
| GET | `/api/auth/mfa/status` | `core.user` | `status` | `back/core/user/mfa.rs:170` |
| POST | `/api/auth/mfa/setup` | `core.user` | `setup` | `back/core/user/mfa.rs:171` |
| POST | `/api/auth/mfa/confirm` | `core.user` | `confirm` | `back/core/user/mfa.rs:172` |
| POST | `/api/auth/mfa/disable` | `core.user` | `disable` | `back/core/user/mfa.rs:173` |
| POST | `/api/auth/mfa/recovery-codes` | `core.user` | `regenerate` | `back/core/user/mfa.rs:174` |
| GET | `/api/auth/me` | `core.user` | `me` | `back/core/user/mod.rs:259` |
| GET | `/api/auth/me/help-dismissals` | `core.user` | `help_dismissals` | `back/core/user/mod.rs:260` |
| PUT | `/api/auth/me/help-dismissals/{key}` | `core.user` | `accounts::dismiss_help` | `back/core/user/mod.rs:261` |
| GET | `/api/auth/registration-status` | `core.user` | `registration_status` | `back/core/user/mod.rs:265` |
| POST | `/api/auth/logout` | `core.user` | `logout` | `back/core/user/sessions.rs:191` |
| POST | `/api/auth/refresh` | `core.user` | `refresh` | `back/core/user/sessions.rs:192` |
| POST | `/api/auth/keep-alive` | `core.user` | `keep_alive` | `back/core/user/sessions.rs:193` |
| POST | `/api/authorize/switch-role` | `core.user` | `switch_role` | `back/core/user/sessions.rs:194` |
| GET | `/api/auth/me/tokens` | `core.user` | `list` | `back/core/user/tokens.rs:145` |
| POST | `/api/auth/me/tokens` | `core.user` | `create` | `back/core/user/tokens.rs:145` |
| PUT | `/api/auth/me/tokens/{id}` | `core.user` | `update` | `back/core/user/tokens.rs:146` |
| DELETE | `/api/auth/me/tokens/{id}` | `core.user` | `remove` | `back/core/user/tokens.rs:146` |

## Modèles DbAdmin

| Table | Constante | Module | Source |
|---|---|---|---|
| `agent_teams` | `AGENT_TEAMS` | `app.agent` | `back/app/agent/models.rs:5` |
| `agents` | `AGENTS` | `app.agent` | `back/app/agent/models.rs:23` |
| `titles` | `TITLES` | `app.agent` | `back/app/agent/models.rs:73` |
| `calendar_actions` | `CALENDAR_ACTIONS` | `app.calendar` | `back/app/calendar/models.rs:16` |
| `calendar_event_exceptions` | `CALENDAR_EVENT_EXCEPTIONS` | `app.calendar` | `back/app/calendar/models.rs:49` |
| `calendar_event_revisions` | `CALENDAR_EVENT_REVISIONS` | `app.calendar` | `back/app/calendar/models.rs:68` |
| `calendar_events` | `CALENDAR_EVENTS` | `app.calendar` | `back/app/calendar/models.rs:99` |
| `calendar_feeds` | `CALENDAR_FEEDS` | `app.calendar` | `back/app/calendar/models.rs:161` |
| `calendar_occurrences` | `CALENDAR_OCCURRENCES` | `app.calendar` | `back/app/calendar/models.rs:223` |
| `calendar_projection_windows` | `CALENDAR_PROJECTION_WINDOWS` | `app.calendar` | `back/app/calendar/models.rs:255` |
| `calendar_sync_operations` | `CALENDAR_SYNC_OPERATIONS` | `app.calendar` | `back/app/calendar/models.rs:276` |
| `calendar_sync_runs` | `CALENDAR_SYNC_RUNS` | `app.calendar` | `back/app/calendar/models.rs:312` |
| `calendar_triggers` | `CALENDAR_TRIGGERS` | `app.calendar` | `back/app/calendar/models.rs:342` |
| `chat_desktop_screen_requests` | `CHAT_DESKTOP_SCREEN_REQUESTS` | `app.chat` | `back/app/chat/models.rs:14` |
| `chat_desktop_screen_sessions` | `CHAT_DESKTOP_SCREEN_SESSIONS` | `app.chat` | `back/app/chat/models.rs:48` |
| `chat_document_conversations` | `CHAT_DOCUMENT_CONVERSATIONS` | `app.chat` | `back/app/chat/models.rs:68` |
| `chat_draft_files` | `CHAT_DRAFT_FILES` | `app.chat` | `back/app/chat/models.rs:98` |
| `chat_drafts` | `CHAT_DRAFTS` | `app.chat` | `back/app/chat/models.rs:120` |
| `chat_emoji_usages` | `CHAT_EMOJI_USAGES` | `app.chat` | `back/app/chat/models.rs:146` |
| `chat_push_deliveries` | `CHAT_PUSH_DELIVERIES` | `app.chat` | `back/app/chat/models.rs:164` |
| `chat_push_subscriptions` | `CHAT_PUSH_SUBSCRIPTIONS` | `app.chat` | `back/app/chat/models.rs:204` |
| `code_conversation_links` | `CODE_CONVERSATION_LINKS` | `app.code` | `back/app/code/models.rs:11` |
| `code_display_requests` | `CODE_DISPLAY_REQUESTS` | `app.code` | `back/app/code/models.rs:33` |
| `code_grants` | `CODE_GRANTS` | `app.code` | `back/app/code/models.rs:56` |
| `code_sessions` | `CODE_SESSIONS` | `app.code` | `back/app/code/models.rs:84` |
| `code_workspaces` | `CODE_WORKSPACES` | `app.code` | `back/app/code/models.rs:126` |
| `connection_function_state` | `CONNECTION_FUNCTION_STATE` | `app.connection` | `back/app/connection/models.rs:12` |
| `connection_oauth` | `CONNECTION_OAUTH` | `app.connection` | `back/app/connection/models.rs:38` |
| `connection_params` | `CONNECTION_PARAMS` | `app.connection` | `back/app/connection/models.rs:53` |
| `connections` | `CONNECTIONS` | `app.connection` | `back/app/connection/models.rs:74` |
| `service_function_state` | `SERVICE_FUNCTION_STATE` | `app.connection` | `back/app/connection/models.rs:104` |
| `connection_resource_shares` | `CONNECTION_RESOURCE_SHARES` | `app.connection` | `back/app/connection/models.rs:129` |
| `console_exec_credentials` | `CONSOLE_EXEC_CREDENTIALS` | `app.console` | `back/app/console/models.rs:5` |
| `contact_discovery_jobs` | `CONTACT_DISCOVERY_JOBS` | `app.contact` | `back/app/contact/models.rs:5` |
| `address_book_contacts` | `ADDRESS_BOOK_CONTACTS` | `app.contact` | `back/app/contact/models.rs:54` |
| `conversation_delivery_resolutions` | `CONVERSATION_DELIVERY_RESOLUTIONS` | `app.conversation` | `back/app/conversation/models.rs:17` |
| `conversation_notification_resolutions` | `CONVERSATION_NOTIFICATION_RESOLUTIONS` | `app.conversation` | `back/app/conversation/models.rs:35` |
| `conversation_process_links` | `CONVERSATION_PROCESS_LINKS` | `app.conversation` | `back/app/conversation/models.rs:61` |
| `conversation_round_attempts` | `CONVERSATION_ROUND_ATTEMPTS` | `app.conversation` | `back/app/conversation/models.rs:106` |
| `conversation_round_messages` | `CONVERSATION_ROUND_MESSAGES` | `app.conversation` | `back/app/conversation/models.rs:132` |
| `conversation_rounds` | `CONVERSATION_ROUNDS` | `app.conversation` | `back/app/conversation/models.rs:172` |
| `conversation_work_links` | `CONVERSATION_WORK_LINKS` | `app.conversation` | `back/app/conversation/models.rs:265` |
| `deep_events` | `DEEP_EVENTS` | `app.conversation` | `back/app/conversation/models.rs:308` |
| `deep_room_modes` | `DEEP_ROOM_MODES` | `app.conversation` | `back/app/conversation/models.rs:327` |
| `deep_sessions` | `DEEP_SESSIONS` | `app.conversation` | `back/app/conversation/models.rs:338` |
| `deep_submissions` | `DEEP_SUBMISSIONS` | `app.conversation` | `back/app/conversation/models.rs:378` |
| `dataset_aliases` | `DATASET_ALIASES` | `app.document` | `back/app/document/models.rs:33` |
| `dataset_app_consents` | `DATASET_APP_CONSENTS` | `app.document` | `back/app/document/models.rs:56` |
| `dataset_appearances` | `DATASET_APPEARANCES` | `app.document` | `back/app/document/models.rs:94` |
| `dataset_attachments` | `DATASET_ATTACHMENTS` | `app.document` | `back/app/document/models.rs:115` |
| `dataset_grants` | `DATASET_GRANTS` | `app.document` | `back/app/document/models.rs:149` |
| `dataset_revisions` | `DATASET_REVISIONS` | `app.document` | `back/app/document/models.rs:180` |
| `dataset_search_chunks` | `DATASET_SEARCH_CHUNKS` | `app.document` | `back/app/document/models.rs:206` |
| `dataset_search_indexes` | `DATASET_SEARCH_INDEXES` | `app.document` | `back/app/document/models.rs:227` |
| `dataset_tag_assignments` | `DATASET_TAG_ASSIGNMENTS` | `app.document` | `back/app/document/models.rs:251` |
| `dataset_tags` | `DATASET_TAGS` | `app.document` | `back/app/document/models.rs:270` |
| `dataset_write_budgets` | `DATASET_WRITE_BUDGETS` | `app.document` | `back/app/document/models.rs:300` |
| `datasets` | `DATASETS` | `app.document` | `back/app/document/models.rs:321` |
| `document_app_grants` | `DOCUMENT_APP_GRANTS` | `app.document` | `back/app/document/models.rs:380` |
| `document_app_write_budgets` | `DOCUMENT_APP_WRITE_BUDGETS` | `app.document` | `back/app/document/models.rs:418` |
| `document_attachments` | `DOCUMENT_ATTACHMENTS` | `app.document` | `back/app/document/models.rs:439` |
| `document_automation_jobs` | `DOCUMENT_AUTOMATION_JOBS` | `app.document` | `back/app/document/models.rs:461` |
| `document_icons` | `DOCUMENT_ICONS` | `app.document` | `back/app/document/models.rs:492` |
| `document_list_positions` | `DOCUMENT_LIST_POSITIONS` | `app.document` | `back/app/document/models.rs:511` |
| `document_nesting` | `DOCUMENT_NESTING` | `app.document` | `back/app/document/models.rs:531` |
| `document_revisions` | `DOCUMENT_REVISIONS` | `app.document` | `back/app/document/models.rs:564` |
| `document_sharing_intents` | `DOCUMENT_SHARING_INTENTS` | `app.document` | `back/app/document/models.rs:622` |
| `document_sources` | `DOCUMENT_SOURCES` | `app.document` | `back/app/document/models.rs:638` |
| `document_tag_assignments` | `DOCUMENT_TAG_ASSIGNMENTS` | `app.document` | `back/app/document/models.rs:673` |
| `document_tag_icons` | `DOCUMENT_TAG_ICONS` | `app.document` | `back/app/document/models.rs:692` |
| `document_tags` | `DOCUMENT_TAGS` | `app.document` | `back/app/document/models.rs:716` |
| `document_urls` | `DOCUMENT_URLS` | `app.document` | `back/app/document/models.rs:758` |
| `documents` | `DOCUMENTS` | `app.document` | `back/app/document/models.rs:774` |
| `documentation_passages` | `DOCUMENTATION_PASSAGES` | `app.documentation` | `back/app/documentation/models.rs:5` |
| `dream_event_rulesets` | `RULESETS` | `app.dream` | `back/app/dream/models.rs:12` |
| `dream_event_instances` | `EVENT_INSTANCES` | `app.dream` | `back/app/dream/models.rs:26` |
| `dream_event_occurrences` | `OCCURRENCES` | `app.dream` | `back/app/dream/models.rs:38` |
| `dream_event_deliveries` | `DELIVERIES` | `app.dream` | `back/app/dream/models.rs:73` |
| `dream_monitoring` | `DREAM_MONITORING` | `app.dream` | `back/app/dream/models.rs:113` |
| `dream_receipts` | `DREAM_RECEIPTS` | `app.dream` | `back/app/dream/models.rs:132` |
| `file_user_access` | `FILE_USER_ACCESS` | `app.file_share` | `back/app/file_share/models.rs:17` |
| `file_agent_access` | `FILE_AGENT_ACCESS` | `app.file_share` | `back/app/file_share/models.rs:37` |
| `file_catalog_entries` | `FILE_CATALOG_ENTRIES` | `app.file_share` | `back/app/file_share/models.rs:57` |
| `file_index_runs` | `FILE_INDEX_RUNS` | `app.file_share` | `back/app/file_share/models.rs:104` |
| `file_observation_repairs` | `FILE_OBSERVATION_REPAIRS` | `app.file_share` | `back/app/file_share/models.rs:143` |
| `file_operation_memos` | `FILE_OPERATION_MEMOS` | `app.file_share` | `back/app/file_share/models.rs:180` |
| `file_owners` | `FILE_OWNERS` | `app.file_share` | `back/app/file_share/models.rs:200` |
| `resource_index_contents` | `RESOURCE_INDEX_CONTENTS` | `app.file_share` | `back/app/file_share/models.rs:215` |
| `resource_index_links` | `RESOURCE_INDEX_LINKS` | `app.file_share` | `back/app/file_share/models.rs:240` |
| `resource_index_passages` | `RESOURCE_INDEX_PASSAGES` | `app.file_share` | `back/app/file_share/models.rs:266` |
| `resource_index_sources` | `RESOURCE_INDEX_SOURCES` | `app.file_share` | `back/app/file_share/models.rs:299` |
| `goal_calendar_plans` | `GOAL_CALENDAR_PLANS` | `app.goal` | `back/app/goal/models.rs:41` |
| `goal_categories` | `GOAL_CATEGORIES` | `app.goal` | `back/app/goal/models.rs:65` |
| `goal_cycle_triggers` | `GOAL_CYCLE_TRIGGERS` | `app.goal` | `back/app/goal/models.rs:86` |
| `goal_cycles` | `GOAL_CYCLES` | `app.goal` | `back/app/goal/models.rs:119` |
| `goal_manual_runs` | `GOAL_MANUAL_RUNS` | `app.goal` | `back/app/goal/models.rs:182` |
| `goal_occurrences` | `GOAL_OCCURRENCES` | `app.goal` | `back/app/goal/models.rs:209` |
| `goals` | `GOALS` | `app.goal` | `back/app/goal/models.rs:249` |
| `agent_harnesses` | `AGENT_HARNESSES` | `app.harnesses` | `back/app/harnesses/models.rs:9` |
| `harness_execution_configurations` | `HARNESS_EXECUTION_CONFIGURATIONS` | `app.harnesses` | `back/app/harnesses/models.rs:42` |
| `harnesses` | `HARNESSES` | `app.harnesses` | `back/app/harnesses/models.rs:69` |
| `failure_incident_traces` | `FAILURE_INCIDENT_TRACES` | `app.incident` | `back/app/incident/models.rs:9` |
| `failure_incidents` | `FAILURE_INCIDENTS` | `app.incident` | `back/app/incident/models.rs:31` |
| `failure_patterns` | `FAILURE_PATTERNS` | `app.incident` | `back/app/incident/models.rs:113` |
| `lab_agent_reviews` | `LAB_AGENT_REVIEWS` | `app.lab` | `back/app/lab/models.rs:22` |
| `lab_commands` | `LAB_COMMANDS` | `app.lab` | `back/app/lab/models.rs:60` |
| `lab_evaluation_cases` | `LAB_EVALUATION_CASES` | `app.lab` | `back/app/lab/models.rs:91` |
| `lab_evaluation_datasets` | `LAB_EVALUATION_DATASETS` | `app.lab` | `back/app/lab/models.rs:141` |
| `lab_evaluation_run_cases` | `LAB_EVALUATION_RUN_CASES` | `app.lab` | `back/app/lab/models.rs:176` |
| `lab_evaluation_runs` | `LAB_EVALUATION_RUNS` | `app.lab` | `back/app/lab/models.rs:221` |
| `lab_human_reviews` | `LAB_HUMAN_REVIEWS` | `app.lab` | `back/app/lab/models.rs:295` |
| `lab_judgment_campaigns` | `LAB_JUDGMENT_CAMPAIGNS` | `app.lab` | `back/app/lab/models.rs:331` |
| `lab_judgment_results` | `LAB_JUDGMENT_RESULTS` | `app.lab` | `back/app/lab/models.rs:362` |
| `lab_operation_results` | `LAB_OPERATION_RESULTS` | `app.lab` | `back/app/lab/models.rs:399` |
| `lab_operations` | `LAB_OPERATIONS` | `app.lab` | `back/app/lab/models.rs:422` |
| `lab_process_campaigns` | `LAB_PROCESS_CAMPAIGNS` | `app.lab` | `back/app/lab/models.rs:455` |
| `lab_process_cases` | `LAB_PROCESS_CASES` | `app.lab` | `back/app/lab/models.rs:498` |
| `lab_process_tests` | `LAB_PROCESS_TESTS` | `app.lab` | `back/app/lab/models.rs:533` |
| `lab_work_diagnoses` | `LAB_WORK_DIAGNOSES` | `app.lab` | `back/app/lab/models.rs:557` |
| `lab_work_items` | `LAB_WORK_ITEMS` | `app.lab` | `back/app/lab/models.rs:592` |
| `llm_execution_receipts` | `LLM_EXECUTION_RECEIPTS` | `app.llm` | `back/app/llm/models.rs:25` |
| `llm_execution_states` | `LLM_EXECUTION_STATES` | `app.llm` | `back/app/llm/models.rs:40` |
| `llm_call_events` | `LLM_CALL_EVENTS` | `app.llm` | `back/app/llm/models.rs:64` |
| `llm_calls` | `LLM_CALLS` | `app.llm` | `back/app/llm/models.rs:96` |
| `llm_credit_grants` | `LLM_CREDIT_GRANTS` | `app.llm` | `back/app/llm/models.rs:217` |
| `llm_credit_requests` | `LLM_CREDIT_REQUESTS` | `app.llm` | `back/app/llm/models.rs:246` |
| `llm_document_analyses` | `LLM_DOCUMENT_ANALYSES` | `app.llm` | `back/app/llm/models.rs:278` |
| `llm_inference_attempts` | `LLM_INFERENCE_ATTEMPTS` | `app.llm` | `back/app/llm/models.rs:314` |
| `llm_inference_commands` | `LLM_INFERENCE_COMMANDS` | `app.llm` | `back/app/llm/models.rs:339` |
| `llm_inferences` | `LLM_INFERENCES` | `app.llm` | `back/app/llm/models.rs:363` |
| `llm_profiles` | `LLM_PROFILES` | `app.llm` | `back/app/llm/models.rs:393` |
| `llm_provider_permits` | `LLM_PROVIDER_PERMITS` | `app.llm` | `back/app/llm/models.rs:449` |
| `llm_chatgpt_settings` | `LLM_CHATGPT_SETTINGS` | `app.llm` | `back/app/llm/models.rs:468` |
| `llm_providers` | `LLM_PROVIDERS` | `app.llm` | `back/app/llm/models.rs:483` |
| `llm_user_budgets` | `LLM_USER_BUDGETS` | `app.llm` | `back/app/llm/models.rs:540` |
| `llms` | `LLMS` | `app.llm` | `back/app/llm/models.rs:567` |
| `user_llm_preferences` | `USER_LLM_PREFERENCES` | `app.llm` | `back/app/llm/models.rs:626` |
| `agent_mcp_tokens` | `AGENT_MCP_TOKENS` | `app.mcp` | `back/app/mcp/models.rs:5` |
| `memory_associations` | `MEMORY_ASSOCIATIONS` | `app.memory` | `back/app/memory/models.rs:26` |
| `memory_automation_jobs` | `MEMORY_AUTOMATION_JOBS` | `app.memory` | `back/app/memory/models.rs:51` |
| `memory_candidates` | `MEMORY_CANDIDATES` | `app.memory` | `back/app/memory/models.rs:79` |
| `memory_contact_identities` | `MEMORY_CONTACT_IDENTITIES` | `app.memory` | `back/app/memory/models.rs:126` |
| `memory_contact_items` | `MEMORY_CONTACT_ITEMS` | `app.memory` | `back/app/memory/models.rs:176` |
| `memory_context_edges` | `MEMORY_CONTEXT_EDGES` | `app.memory` | `back/app/memory/models.rs:210` |
| `memory_context_nodes` | `MEMORY_CONTEXT_NODES` | `app.memory` | `back/app/memory/models.rs:236` |
| `memory_embedding_chunks` | `MEMORY_EMBEDDING_CHUNKS` | `app.memory` | `back/app/memory/models.rs:266` |
| `memory_embedding_manifests` | `MEMORY_EMBEDDING_MANIFESTS` | `app.memory` | `back/app/memory/models.rs:297` |
| `memory_findings` | `MEMORY_FINDINGS` | `app.memory` | `back/app/memory/models.rs:319` |
| `memory_graph_positions` | `MEMORY_GRAPH_POSITIONS` | `app.memory` | `back/app/memory/models.rs:369` |
| `memory_graph_views` | `MEMORY_GRAPH_VIEWS` | `app.memory` | `back/app/memory/models.rs:385` |
| `memory_items` | `MEMORY_ITEMS` | `app.memory` | `back/app/memory/models.rs:410` |
| `memory_links` | `MEMORY_LINKS` | `app.memory` | `back/app/memory/models.rs:510` |
| `memory_revisions` | `MEMORY_REVISIONS` | `app.memory` | `back/app/memory/models.rs:557` |
| `memory_sources` | `MEMORY_SOURCES` | `app.memory` | `back/app/memory/models.rs:602` |
| `memory_topic_contact_items` | `MEMORY_TOPIC_CONTACT_ITEMS` | `app.memory` | `back/app/memory/models.rs:637` |
| `memory_topic_contact_scopes` | `MEMORY_TOPIC_CONTACT_SCOPES` | `app.memory` | `back/app/memory/models.rs:662` |
| `memory_urls` | `MEMORY_URLS` | `app.memory` | `back/app/memory/models.rs:697` |
| `memory_usages` | `MEMORY_USAGES` | `app.memory` | `back/app/memory/models.rs:715` |
| `messenger_files` | `MESSENGER_FILES` | `app.messenger` | `back/app/messenger/models.rs:15` |
| `messenger_interactions` | `MESSENGER_INTERACTIONS` | `app.messenger` | `back/app/messenger/models.rs:49` |
| `messenger_listener_state` | `MESSENGER_LISTENER_STATE` | `app.messenger` | `back/app/messenger/models.rs:96` |
| `messenger_message_files` | `MESSENGER_MESSAGE_FILES` | `app.messenger` | `back/app/messenger/models.rs:117` |
| `messenger_messages` | `MESSENGER_MESSAGES` | `app.messenger` | `back/app/messenger/models.rs:132` |
| `messenger_room_users` | `MESSENGER_ROOM_USERS` | `app.messenger` | `back/app/messenger/models.rs:229` |
| `messenger_rooms` | `MESSENGER_ROOMS` | `app.messenger` | `back/app/messenger/models.rs:265` |
| `messenger_users` | `MESSENGER_USERS` | `app.messenger` | `back/app/messenger/models.rs:299` |
| `permission_decisions` | `PERMISSION_DECISIONS` | `app.messenger` | `back/app/messenger/models.rs:338` |
| `multimedia_delivery_resolutions` | `MULTIMEDIA_DELIVERY_RESOLUTIONS` | `app.multimedia` | `back/app/multimedia/models.rs:9` |
| `multimedia_generations` | `MULTIMEDIA_GENERATIONS` | `app.multimedia` | `back/app/multimedia/models.rs:29` |
| `multimedia_output_receipts` | `MULTIMEDIA_OUTPUT_RECEIPTS` | `app.multimedia` | `back/app/multimedia/models.rs:66` |
| `plugin_development_samples` | `PLUGIN_DEVELOPMENT_SAMPLES` | `app.plugin` | `back/app/plugin/models.rs:9` |
| `plugin_events` | `PLUGIN_EVENTS` | `app.plugin` | `back/app/plugin/models.rs:21` |
| `plugin_releases` | `PLUGIN_RELEASES` | `app.plugin` | `back/app/plugin/models.rs:42` |
| `process_definition_grants` | `PROCESS_DEFINITION_GRANTS` | `app.process` | `back/app/process/models.rs:20` |
| `process_definition_revisions` | `PROCESS_DEFINITION_REVISIONS` | `app.process` | `back/app/process/models.rs:51` |
| `process_definitions` | `PROCESS_DEFINITIONS` | `app.process` | `back/app/process/models.rs:73` |
| `process_message_dispatches` | `PROCESS_MESSAGE_DISPATCHES` | `app.process` | `back/app/process/models.rs:138` |
| `process_node_attempts` | `PROCESS_NODE_ATTEMPTS` | `app.process` | `back/app/process/models.rs:183` |
| `process_node_runs` | `PROCESS_NODE_RUNS` | `app.process` | `back/app/process/models.rs:211` |
| `process_parallel_start_groups` | `PROCESS_PARALLEL_START_GROUPS` | `app.process` | `back/app/process/models.rs:234` |
| `process_run_events` | `PROCESS_RUN_EVENTS` | `app.process` | `back/app/process/models.rs:263` |
| `process_run_files` | `PROCESS_RUN_FILES` | `app.process` | `back/app/process/models.rs:283` |
| `process_runs` | `PROCESS_RUNS` | `app.process` | `back/app/process/models.rs:320` |
| `process_signal_deliveries` | `PROCESS_SIGNAL_DELIVERIES` | `app.process` | `back/app/process/models.rs:412` |
| `process_signal_start_deliveries` | `PROCESS_SIGNAL_START_DELIVERIES` | `app.process` | `back/app/process/models.rs:452` |
| `process_start_jobs` | `PROCESS_START_JOBS` | `app.process` | `back/app/process/models.rs:496` |
| `process_variable_changes` | `PROCESS_VARIABLE_CHANGES` | `app.process` | `back/app/process/models.rs:516` |
| `project_task_status` | `PROJECT_TASK_STATUS` | `app.project` | `back/app/project/models.rs:31` |
| `project_trackers` | `PROJECT_TRACKERS` | `app.project` | `back/app/project/models.rs:61` |
| `project_categories` | `PROJECT_CATEGORIES` | `app.project` | `back/app/project/models.rs:87` |
| `projects` | `PROJECTS` | `app.project` | `back/app/project/models.rs:108` |
| `user_project_preferences` | `PREFERENCES` | `app.project` | `back/app/project/models.rs:138` |
| `project_tasks` | `PROJECT_TASKS` | `app.project` | `back/app/project/models.rs:152` |
| `project_task_events` | `PROJECT_TASK_EVENTS` | `app.project` | `back/app/project/models.rs:217` |
| `project_task_comments` | `PROJECT_TASK_COMMENTS` | `app.project` | `back/app/project/models.rs:252` |
| `project_task_attachments` | `PROJECT_TASK_ATTACHMENTS` | `app.project` | `back/app/project/models.rs:276` |
| `project_time_entries` | `PROJECT_TIME_ENTRIES` | `app.project` | `back/app/project/models.rs:300` |
| `project_task_relations` | `PROJECT_TASK_RELATIONS` | `app.project` | `back/app/project/models.rs:329` |
| `project_task_topics` | `PROJECT_TASK_TOPICS` | `app.project` | `back/app/project/models.rs:361` |
| `desktop_mcp_relays` | `DESKTOP_MCP_RELAYS` | `app.services` | `back/app/services/models.rs:14` |
| `desktop_mcp_requests` | `DESKTOP_MCP_REQUESTS` | `app.services` | `back/app/services/models.rs:28` |
| `runtime_action_permissions` | `RUNTIME_ACTION_PERMISSIONS` | `app.services` | `back/app/services/models.rs:47` |
| `runtime_run_grants` | `RUNTIME_RUN_GRANTS` | `app.services` | `back/app/services/models.rs:76` |
| `service_action_authorizations` | `SERVICE_ACTION_AUTHORIZATIONS` | `app.services` | `back/app/services/models.rs:106` |
| `service_work_mcp_receipts` | `SERVICE_WORK_MCP_RECEIPTS` | `app.services` | `back/app/services/models.rs:194` |
| `services` | `SERVICES` | `app.services` | `back/app/services/models.rs:215` |
| `tool_search_documents` | `TOOL_SEARCH_DOCUMENTS` | `app.services` | `back/app/services/models.rs:253` |
| `share_configs` | `SHARE_CONFIGS` | `app.share` | `back/app/share/models.rs:5` |
| `share_effective_access` | `SHARE_EFFECTIVE_ACCESS` | `app.share` | `back/app/share/models.rs:36` |
| `share_grants` | `SHARE_GRANTS` | `app.share` | `back/app/share/models.rs:59` |
| `agent_skill_categories` | `AGENT_SKILL_CATEGORIES` | `app.skill` | `back/app/skill/models.rs:12` |
| `agent_skills` | `AGENT_SKILLS` | `app.skill` | `back/app/skill/models.rs:35` |
| `skill_categories` | `SKILL_CATEGORIES` | `app.skill` | `back/app/skill/models.rs:58` |
| `skill_learning_evidences` | `SKILL_LEARNING_EVIDENCES` | `app.skill` | `back/app/skill/models.rs:82` |
| `skill_ownership_releases` | `SKILL_OWNERSHIP_RELEASES` | `app.skill` | `back/app/skill/models.rs:112` |
| `skills` | `SKILLS` | `app.skill` | `back/app/skill/models.rs:144` |
| `topics` | `TOPICS` | `app.topic` | `back/app/topic/models.rs:5` |
| `voice_sessions` | `VOICE_SESSIONS` | `app.voice` | `back/app/voice/models.rs:5` |
| `voice_turn_deletions` | `VOICE_TURN_DELETIONS` | `app.voice` | `back/app/voice/models.rs:46` |
| `work_amendments` | `WORK_AMENDMENTS` | `app.work` | `back/app/work/models.rs:18` |
| `work_attempts` | `WORK_ATTEMPTS` | `app.work` | `back/app/work/models.rs:40` |
| `work_file_link_repairs` | `WORK_FILE_LINK_REPAIRS` | `app.work` | `back/app/work/models.rs:68` |
| `work` | `TASKS` | `app.work` | `back/app/work/models.rs:85` |
| `mail_sync_targets` | `MAIL_SYNC` | `bridge.mail` | `back/bridge/mail/models.rs:15` |
| `mail_cache_entries` | `MAIL_CACHE` | `bridge.mail` | `back/bridge/mail/models.rs:39` |
| `mail_inbound_receipts` | `MAIL_INBOUND_RECEIPTS` | `bridge.mail` | `back/bridge/mail/models.rs:62` |
| `mail_outbound_deliveries` | `MAIL_OUTBOUND_DELIVERIES` | `bridge.mail` | `back/bridge/mail/models.rs:112` |
| `mail_personal_submissions` | `MAIL_PERSONAL_SUBMISSIONS` | `bridge.mail` | `back/bridge/mail/models.rs:196` |
| `mail_drafts` | `MAIL_DRAFTS` | `bridge.mail` | `back/bridge/mail/models.rs:214` |
| `mail_preferences` | `MAIL_PREFERENCES` | `bridge.mail` | `back/bridge/mail/models.rs:246` |
| `mail_activity_links` | `MAIL_LINKS` | `bridge.mail` | `back/bridge/mail/models.rs:263` |
| `privilege_lists` | `PRIVILEGE_LIST` | `core.authorize` | `back/core/authorize/models.rs:3` |
| `privilege_list_defaults` | `PRIVILEGE_LIST_DEFAULT` | `core.authorize` | `back/core/authorize/models.rs:15` |
| `privileges` | `PRIVILEGE` | `core.authorize` | `back/core/authorize/models.rs:27` |
| `roles` | `ROLE` | `core.authorize` | `back/core/authorize/models.rs:44` |
| `role_privileges` | `ROLE_PRIVILEGE` | `core.authorize` | `back/core/authorize/models.rs:61` |
| `assignments` | `ASSIGNMENT` | `core.authorize` | `back/core/authorize/models.rs:72` |
| `params` | `PARAM` | `core.params` | `back/core/params/models.rs:3` |
| `file_aliases` | `FILE_ALIASES` | `core.storage` | `back/core/storage/models.rs:5` |
| `file_derivatives` | `FILE_DERIVATIVES` | `core.storage` | `back/core/storage/models.rs:17` |
| `file_stores` | `FILE_STORES` | `core.storage` | `back/core/storage/models.rs:31` |
| `files` | `FILES` | `core.storage` | `back/core/storage/models.rs:42` |
| `agent_groups` | `AGENT_GROUPS` | `core.team` | `back/core/team/models.rs:5` |
| `team_audit` | `TEAM_AUDIT` | `core.team` | `back/core/team/models.rs:33` |
| `team_users` | `TEAM_USERS` | `core.team` | `back/core/team/models.rs:55` |
| `users` | `USER` | `core.user` | `back/core/user/models.rs:3` |
| `user_help_dismissals` | `USER_HELP_DISMISSAL` | `core.user` | `back/core/user/models.rs:41` |
| `user_tokens` | `USER_TOKEN` | `core.user` | `back/core/user/models.rs:54` |
| `user_refresh_sessions` | `REFRESH_SESSION` | `core.user` | `back/core/user/models.rs:74` |

## Outils MCP natifs

| Nom | Namespace | Module | Source |
|---|---|---|---|
| `console_status` | `console` | `app.services` | `back/app/services/native_capabilities/console.rs:6` |
| `lab_process_campaign_get` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:64` |
| `lab_work_candidates` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:70` |
| `lab_work_list` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:76` |
| `lab_source_list` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:82` |
| `lab_topic_messages_preview` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:88` |
| `lab_topic_agent_list` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:94` |
| `lab_topic_person_list` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:100` |
| `lab_prompt_defaults` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:106` |
| `lab_review_list` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:112` |
| `lab_review_get` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:118` |
| `lab_operation_get` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:124` |
| `lab_dataset_list` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:130` |
| `lab_dataset_get` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:136` |
| `lab_case_list` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:142` |
| `lab_case_get` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:148` |
| `lab_run_list` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:154` |
| `lab_run_get` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:160` |
| `lab_run_compare` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:166` |
| `lab_run_results` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:172` |
| `lab_campaign_list` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:178` |
| `lab_campaign_get` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:184` |
| `lab_list` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:190` |
| `lab_input_preview` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:196` |
| `lab_get` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:202` |
| `lab_models` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:208` |
| `lab_review_submit` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:307` |
| `lab_process_dataset_create` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:313` |
| `lab_process_dataset_generate` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:319` |
| `lab_process_campaign_start` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:325` |
| `lab_process_campaign_cancel` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:331` |
| `lab_operation_cancel` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:337` |
| `lab_run_cancel` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:343` |
| `lab_run_delete` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:349` |
| `lab_work_add` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:355` |
| `lab_work_remove` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:361` |
| `lab_work_diagnoses` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:367` |
| `lab_content_read` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:373` |
| `lab_dataset_create` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:379` |
| `lab_dataset_clone` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:385` |
| `lab_dataset_delete` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:391` |
| `lab_dataset_update` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:397` |
| `lab_case_update` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:403` |
| `lab_case_import` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:409` |
| `lab_topic_messages_import` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:415` |
| `lab_case_restore_source` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:421` |
| `lab_case_create` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:427` |
| `lab_case_duplicate` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:433` |
| `lab_case_delete` | `lab` | `app.services` | `back/app/services/native_capabilities/lab.rs:439` |
| `mail_process` | `mail` | `app.services` | `back/app/services/native_capabilities/mail.rs:7` |
| `mail_reply` | `mail` | `app.services` | `back/app/services/native_capabilities/mail.rs:51` |
| `mail_forward` | `mail` | `app.services` | `back/app/services/native_capabilities/mail.rs:57` |
| `mail_send` | `mail` | `app.services` | `back/app/services/native_capabilities/mail.rs:63` |
| `mail_set_flags` | `mail` | `app.services` | `back/app/services/native_capabilities/mail.rs:69` |
| `mail_move` | `mail` | `app.services` | `back/app/services/native_capabilities/mail.rs:75` |
| `mail_trash` | `mail` | `app.services` | `back/app/services/native_capabilities/mail.rs:81` |
| `mail_get` | `mail` | `app.services` | `back/app/services/native_capabilities/mail.rs:118` |
| `mail_search` | `mail` | `app.services` | `back/app/services/native_capabilities/mail.rs:124` |
| `mail_connection_status` | `mail` | `app.services` | `back/app/services/native_capabilities/mail.rs:130` |
| `mail_list_mailboxes` | `mail` | `app.services` | `back/app/services/native_capabilities/mail.rs:136` |
| `process_admin_engines` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:33` |
| `process_admin_list` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:39` |
| `process_admin_get` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:45` |
| `process_history` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:51` |
| `process_admin_list_runs` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:57` |
| `process_admin_get_run` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:63` |
| `process_run_children` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:69` |
| `process_run_occurrence` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:75` |
| `process_run_metrics` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:81` |
| `process_validate` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:87` |
| `process_analyze_run` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:179` |
| `process_admin_analyze_run` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:185` |
| `process_admin_refresh_run` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:191` |
| `process_run_retry` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:197` |
| `process_admin_retry_run` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:203` |
| `process_admin_delete_run` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:209` |
| `process_admin_sync` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:215` |
| `process_run_signal` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:221` |
| `process_run_control` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:227` |
| `process_run_cancel` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:233` |
| `process_admin_cancel_run` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:239` |
| `process_admin_start` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:246` |
| `process_create` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:252` |
| `process_update` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:258` |
| `process_restore` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:264` |
| `process_archive` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:270` |
| `process_share` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:276` |
| `process_admin_create` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:282` |
| `process_admin_delete` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:288` |
| `process_admin_update` | `process` | `app.services` | `back/app/services/native_capabilities/process.rs:294` |
| `agent_group_create` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:143` |
| `agent_group_delete` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:149` |
| `agent_group_update` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:155` |
| `agent_title_create` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:161` |
| `agent_title_delete` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:167` |
| `agent_title_update` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:173` |
| `agent_team_set` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:179` |
| `agent_avatar_delete` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:185` |
| `agent_update` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:191` |
| `agent_delete` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:197` |
| `agent_create` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:203` |
| `agent_connection_create` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:209` |
| `agent_connection_delete` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:215` |
| `agent_connection_function_set` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:221` |
| `agent_connection_param_delete` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:227` |
| `agent_connection_params_set` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:233` |
| `agent_connection_update` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:239` |
| `agent_avatar_set` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:245` |
| `agent_avatar_generate` | `references` | `app.services` | `back/app/services/native_capabilities/references.rs:251` |
| `goal_retrospective_evidence` | `review` | `app.services` | `back/app/services/native_capabilities/review.rs:12` |
| `goal_retrospective_learn` | `review` | `app.services` | `back/app/services/native_capabilities/review.rs:18` |
| `goal_retrospective_record` | `review` | `app.services` | `back/app/services/native_capabilities/review.rs:24` |
| `goal_ask_referrer` | `review` | `app.services` | `back/app/services/native_capabilities/review.rs:73` |
| `search_web` | `search` | `app.services` | `back/app/services/native_capabilities/search.rs:9` |
| `skills_list` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:50` |
| `skill_read` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:56` |
| `chat_round_get` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:83` |
| `voice_turn_get` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:84` |
| `incident_get` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:85` |
| `incidents_list` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:91` |
| `llm_call` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:97` |
| `llm_calls` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:103` |
| `document_revision_list` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:137` |
| `document_revision_compare` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:138` |
| `document_sharing` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:139` |
| `file_schemes` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:140` |
| `file_search` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:141` |
| `dataset_query` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:142` |
| `document_chart` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:143` |
| `document_analysis_get` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:146` |
| `chat_screenshot` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:167` |
| `chat_repository_show` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:183` |
| `document_show` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:189` |
| `work_cancel` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:302` |
| `work_pause` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:308` |
| `work_resume` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:314` |
| `work_list` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:337` |
| `work_run` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:343` |
| `messenger_send_message_to_user` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:349` |
| `messenger_list_rooms` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:356` |
| `messenger_search_users` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:362` |
| `messenger_room_history` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:368` |
| `messenger_room_send_file` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:374` |
| `messenger_send_audio_message` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:378` |
| `messenger_send_file_to_user` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:384` |
| `messenger_room_send_message` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:394` |
| `work_get` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:430` |
| `work_update` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:436` |
| `process_activity_question` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:475` |
| `process_activity_complete` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:478` |
| `agent_get` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:510` |
| `agent_connection_function_list` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:546` |
| `agent_connection_get` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:552` |
| `agent_connection_list` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:558` |
| `agent_service_list` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:564` |
| `agent_harness_set` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:635` |
| `agent_harness_reset` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:641` |
| `agent_harness_get` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:647` |
| `agent_harness_blockers` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:653` |
| `agent_options` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:659` |
| `agent_title_list` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:665` |
| `agent_group_list` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:671` |
| `agent_team_list` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:677` |
| `audio_transcribe` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:684` |
| `image_read` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:690` |
| `file_to_pdf` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:696` |
| `file_create` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:714` |
| `services_list` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:801` |
| `service_get` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:811` |
| `service_connection_function_list` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:835` |
| `service_connection_get` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:841` |
| `service_function_get` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:847` |
| `service_function_list` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:853` |
| `service_impact` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:859` |
| `file_move` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:889` |
| `file_delete` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:890` |
| `skill_delete` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:891` |
| `skill_release_ownership` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:897` |
| `skill_update` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:903` |
| `skill_set_enabled` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:909` |
| `skill_set_authorization` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:915` |
| `skill_set_category_authorization` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:921` |
| `goal_complete` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:935` |
| `goal_update` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:936` |
| `goal_update_suivi` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:937` |
| `goal_delete` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:938` |
| `goal_create` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:939` |
| `goal_pause` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:940` |
| `goal_resume` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:941` |
| `goal_run_now` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:942` |
| `topic_create` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:958` |
| `topic_list` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:959` |
| `topic_items_list` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:960` |
| `document_share` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1131` |
| `image_from_pdf` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1137` |
| `document_analyze` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1143` |
| `sound_generate` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1149` |
| `music_generate` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1155` |
| `image_generate` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1162` |
| `document_analysis_cancel` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1168` |
| `service_create` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1174` |
| `service_update` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1180` |
| `service_delete` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1186` |
| `service_connection_test` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1192` |
| `service_catalog_refresh` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1198` |
| `service_mcp_test` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1204` |
| `service_global_params_set` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1210` |
| `service_function_set` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1216` |
| `service_connection_create` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1222` |
| `service_connection_delete` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1228` |
| `service_connection_function_set` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1234` |
| `service_connection_param_delete` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1240` |
| `service_connection_params_set` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1246` |
| `service_connection_update` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1252` |
| `contact_create` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1292` |
| `memory_summarize` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1380` |
| `memory_remember` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1386` |
| `memory_forget` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1392` |
| `calendar_create_event` | `native_capabilities` | `app.services` | `back/app/services/native_capabilities.rs:1416` |

## Privilèges déclarés

| Constante | Module | Libellé | Source |
|---|---|---|---|
| `DEFINITIONS` | `app.agent` | AGENT_ACCESS | `back/app/agent/privileges.rs:2` |
| `DEFINITIONS` | `app.agent` | AGENT_API_ACCESS | `back/app/agent/privileges.rs:3` |
| `DEFINITIONS` | `app.agent` | AGENT_EDIT | `back/app/agent/privileges.rs:4` |
| `DEFINITIONS` | `app.agent` | AGENT_MANAGE_ALL | `back/app/agent/privileges.rs:5` |
| `DEFINITIONS` | `app.agent` | JANUS_CONFIG_ACCESS | `back/app/agent/privileges.rs:6` |
| `DEFINITIONS` | `app.agent` | JANUS_CONFIG_EDIT | `back/app/agent/privileges.rs:7` |
| `DEFINITIONS` | `app.audio` | AUDIO_CONFIG_ACCESS | `back/app/audio/privileges.rs:1` |
| `DEFINITIONS` | `app.audio` | AUDIO_CONFIG_EDIT | `back/app/audio/privileges.rs:1` |
| `DEFINITIONS` | `app.browser` | BROWSER_CONFIG_ACCESS | `back/app/browser/privileges.rs:1` |
| `DEFINITIONS` | `app.browser` | BROWSER_CONFIG_EDIT | `back/app/browser/privileges.rs:1` |
| `DEFINITIONS` | `app.calendar` | CALENDAR_ACCESS | `back/app/calendar/privileges.rs:1` |
| `DEFINITIONS` | `app.calendar` | CALENDAR_EDIT | `back/app/calendar/privileges.rs:1` |
| `DEFINITIONS` | `app.chat` | CHAT_ACCESS | `back/app/chat/privileges.rs:2` |
| `DEFINITIONS` | `app.chat` | CHAT_CALL | `back/app/chat/privileges.rs:3` |
| `DEFINITIONS` | `app.chat` | CHAT_IMPERSONATE | `back/app/chat/privileges.rs:4` |
| `DEFINITIONS` | `app.chat` | CHAT_MANAGE | `back/app/chat/privileges.rs:5` |
| `DEFINITIONS` | `app.chat` | CHAT_SEND | `back/app/chat/privileges.rs:6` |
| `DEFINITIONS` | `app.code` | CODE_ACCESS | `back/app/code/privileges.rs:1` |
| `DEFINITIONS` | `app.connection` | CONNECTION_ACCESS | `back/app/connection/privileges.rs:2` |
| `DEFINITIONS` | `app.connection` | CONNECTION_EDIT | `back/app/connection/privileges.rs:3` |
| `DEFINITIONS` | `app.connection` | CONNECTION_MANAGE_TEAM | `back/app/connection/privileges.rs:4` |
| `DEFINITIONS` | `app.connection` | CONNECTION_MANAGE_ALL | `back/app/connection/privileges.rs:5` |
| `DEFINITIONS` | `app.console` | CONSOLE_ACCESS | `back/app/console/privileges.rs:1` |
| `DEFINITIONS` | `app.console` | CONSOLE_ADMIN | `back/app/console/privileges.rs:1` |
| `DEFINITIONS` | `app.contact` | CONTACT_ACCESS | `back/app/contact/privileges.rs:1` |
| `DEFINITIONS` | `app.contact` | CONTACT_EDIT | `back/app/contact/privileges.rs:1` |
| `DEFINITIONS` | `app.conversation` | CONVERSATION_ACCESS | `back/app/conversation/privileges.rs:1` |
| `DEFINITIONS` | `app.conversation` | CONVERSATION_CONTROL | `back/app/conversation/privileges.rs:1` |
| `DEFINITIONS` | `app.dashboard` | DASHBOARD_ACCESS | `back/app/dashboard/privileges.rs:1` |
| `DEFINITIONS` | `app.dataset` | DATASET_ADMIN | `back/app/dataset/privileges.rs:1` |
| `DEFINITIONS` | `app.dataset` | DATASET_EDIT | `back/app/dataset/privileges.rs:1` |
| `DEFINITIONS` | `app.dataset` | DATASET_READ | `back/app/dataset/privileges.rs:1` |
| `DEFINITIONS` | `app.document` | DOCUMENT_ACCESS | `back/app/document/privileges.rs:2` |
| `DEFINITIONS` | `app.document` | DOCUMENT_ADMIN | `back/app/document/privileges.rs:3` |
| `DEFINITIONS` | `app.document` | DOCUMENT_ASSIGN_ALL_USERS | `back/app/document/privileges.rs:4` |
| `DEFINITIONS` | `app.document` | DOCUMENT_EDIT | `back/app/document/privileges.rs:5` |
| `DEFINITIONS` | `app.dream` | DREAM_ACCESS | `back/app/dream/privileges.rs:1` |
| `DEFINITIONS` | `app.dream` | DREAM_CONFIG_ACCESS | `back/app/dream/privileges.rs:1` |
| `DEFINITIONS` | `app.dream` | DREAM_EDIT | `back/app/dream/privileges.rs:1` |
| `DEFINITIONS` | `app.file_share` | FILE_ACCESS | `back/app/file_share/privileges.rs:2` |
| `DEFINITIONS` | `app.file_share` | FILE_EDIT | `back/app/file_share/privileges.rs:3` |
| `DEFINITIONS` | `app.file_share` | FILE_INDEX_ACCESS | `back/app/file_share/privileges.rs:4` |
| `DEFINITIONS` | `app.file_share` | FILE_INDEX_RUN | `back/app/file_share/privileges.rs:5` |
| `DEFINITIONS` | `app.goal` | GOAL_ACCESS | `back/app/goal/privileges.rs:2` |
| `DEFINITIONS` | `app.goal` | GOAL_CONFIG_ACCESS | `back/app/goal/privileges.rs:3` |
| `DEFINITIONS` | `app.goal` | GOAL_CONFIG_EDIT | `back/app/goal/privileges.rs:4` |
| `DEFINITIONS` | `app.goal` | GOAL_EDIT | `back/app/goal/privileges.rs:5` |
| `DEFINITIONS` | `app.harnesses` | HARNESS_CONFIG_ACCESS | `back/app/harnesses/privileges.rs:1` |
| `DEFINITIONS` | `app.harnesses` | HARNESS_CONFIG_EDIT | `back/app/harnesses/privileges.rs:1` |
| `DEFINITIONS` | `app.incident` | INCIDENT_ACCESS | `back/app/incident/privileges.rs:1` |
| `DEFINITIONS` | `app.incident` | INCIDENT_EDIT | `back/app/incident/privileges.rs:2` |
| `DEFINITIONS` | `app.incident` | INCIDENT_PURGE | `back/app/incident/privileges.rs:3` |
| `DEFINITIONS` | `app.lab` | CONVERSATION_EXECUTOR_EVALUATION_ACCESS | `back/app/lab/privileges.rs:2` |
| `DEFINITIONS` | `app.lab` | CONVERSATION_EXECUTOR_EVALUATION_EDIT | `back/app/lab/privileges.rs:3` |
| `DEFINITIONS` | `app.lab` | DISPATCHER_EVALUATION_ACCESS | `back/app/lab/privileges.rs:4` |
| `DEFINITIONS` | `app.lab` | DISPATCHER_EVALUATION_EDIT | `back/app/lab/privileges.rs:5` |
| `DEFINITIONS` | `app.lab` | EVALUATION_ACCESS | `back/app/lab/privileges.rs:6` |
| `DEFINITIONS` | `app.lab` | EVALUATION_EDIT | `back/app/lab/privileges.rs:7` |
| `DEFINITIONS` | `app.lab` | GOAL_TRACKING_EVALUATION_ACCESS | `back/app/lab/privileges.rs:8` |
| `DEFINITIONS` | `app.lab` | GOAL_TRACKING_EVALUATION_EDIT | `back/app/lab/privileges.rs:9` |
| `DEFINITIONS` | `app.lab` | MEMORY_EXTRACTION_EVALUATION_ACCESS | `back/app/lab/privileges.rs:10` |
| `DEFINITIONS` | `app.lab` | MEMORY_EXTRACTION_EVALUATION_EDIT | `back/app/lab/privileges.rs:11` |
| `DEFINITIONS` | `app.lab` | OUTCOME_REFLECTION_EVALUATION_ACCESS | `back/app/lab/privileges.rs:12` |
| `DEFINITIONS` | `app.lab` | OUTCOME_REFLECTION_EVALUATION_EDIT | `back/app/lab/privileges.rs:13` |
| `DEFINITIONS` | `app.lab` | PLANNER_EVALUATION_ACCESS | `back/app/lab/privileges.rs:14` |
| `DEFINITIONS` | `app.lab` | PLANNER_EVALUATION_EDIT | `back/app/lab/privileges.rs:15` |
| `DEFINITIONS` | `app.lab` | PROCESS_EVALUATION_ACCESS | `back/app/lab/privileges.rs:16` |
| `DEFINITIONS` | `app.lab` | PROCESS_EVALUATION_EDIT | `back/app/lab/privileges.rs:17` |
| `DEFINITIONS` | `app.lab` | WORK_EXECUTOR_EVALUATION_ACCESS | `back/app/lab/privileges.rs:18` |
| `DEFINITIONS` | `app.lab` | WORK_EXECUTOR_EVALUATION_EDIT | `back/app/lab/privileges.rs:19` |
| `DEFINITIONS` | `app.lab` | TOPIC_CLASSIFICATION_EVALUATION_ACCESS | `back/app/lab/privileges.rs:20` |
| `DEFINITIONS` | `app.lab` | TOPIC_CLASSIFICATION_EVALUATION_EDIT | `back/app/lab/privileges.rs:21` |
| `DEFINITIONS` | `app.lab` | VOICE_EXECUTOR_EVALUATION_ACCESS | `back/app/lab/privileges.rs:22` |
| `DEFINITIONS` | `app.lab` | VOICE_EXECUTOR_EVALUATION_EDIT | `back/app/lab/privileges.rs:23` |
| `DEFINITIONS` | `app.lab` | DISPATCHER_EVALUATION_ACCESS | `back/app/lab/privileges.rs:28` |
| `DEFINITIONS` | `app.lab` | DISPATCHER_EVALUATION_EDIT | `back/app/lab/privileges.rs:28` |
| `DEFINITIONS` | `app.lab` | EVALUATION_ACCESS | `back/app/lab/privileges.rs:29` |
| `DEFINITIONS` | `app.lab` | EVALUATION_EDIT | `back/app/lab/privileges.rs:29` |
| `DEFINITIONS` | `app.lab` | PLANNER_EVALUATION_ACCESS | `back/app/lab/privileges.rs:30` |
| `DEFINITIONS` | `app.lab` | PLANNER_EVALUATION_EDIT | `back/app/lab/privileges.rs:30` |
| `DEFINITIONS` | `app.lab` | TOPIC_CLASSIFICATION_EVALUATION_ACCESS | `back/app/lab/privileges.rs:32` |
| `DEFINITIONS` | `app.lab` | TOPIC_CLASSIFICATION_EVALUATION_EDIT | `back/app/lab/privileges.rs:33` |
| `DEFINITIONS` | `app.lab` | MEMORY_EXTRACTION_EVALUATION_ACCESS | `back/app/lab/privileges.rs:36` |
| `DEFINITIONS` | `app.lab` | MEMORY_EXTRACTION_EVALUATION_EDIT | `back/app/lab/privileges.rs:37` |
| `DEFINITIONS` | `app.lab` | OUTCOME_REFLECTION_EVALUATION_ACCESS | `back/app/lab/privileges.rs:40` |
| `DEFINITIONS` | `app.lab` | OUTCOME_REFLECTION_EVALUATION_EDIT | `back/app/lab/privileges.rs:41` |
| `DEFINITIONS` | `app.lab` | GOAL_TRACKING_EVALUATION_ACCESS | `back/app/lab/privileges.rs:44` |
| `DEFINITIONS` | `app.lab` | GOAL_TRACKING_EVALUATION_EDIT | `back/app/lab/privileges.rs:45` |
| `DEFINITIONS` | `app.lab` | WORK_EXECUTOR_EVALUATION_ACCESS | `back/app/lab/privileges.rs:48` |
| `DEFINITIONS` | `app.lab` | WORK_EXECUTOR_EVALUATION_EDIT | `back/app/lab/privileges.rs:49` |
| `DEFINITIONS` | `app.lab` | CONVERSATION_EXECUTOR_EVALUATION_ACCESS | `back/app/lab/privileges.rs:52` |
| `DEFINITIONS` | `app.lab` | CONVERSATION_EXECUTOR_EVALUATION_EDIT | `back/app/lab/privileges.rs:53` |
| `DEFINITIONS` | `app.lab` | VOICE_EXECUTOR_EVALUATION_ACCESS | `back/app/lab/privileges.rs:56` |
| `DEFINITIONS` | `app.lab` | VOICE_EXECUTOR_EVALUATION_EDIT | `back/app/lab/privileges.rs:57` |
| `DEFINITIONS` | `app.llm` | LLM_API_ACCESS | `back/app/llm/privileges.rs:2` |
| `DEFINITIONS` | `app.llm` | LLM_BUDGET_ADMIN | `back/app/llm/privileges.rs:3` |
| `DEFINITIONS` | `app.llm` | LLM_BUDGET_EDIT_OWN | `back/app/llm/privileges.rs:4` |
| `DEFINITIONS` | `app.llm` | LLM_CALL_ACCESS | `back/app/llm/privileges.rs:5` |
| `DEFINITIONS` | `app.llm` | LLM_CALL_CONTROL | `back/app/llm/privileges.rs:6` |
| `DEFINITIONS` | `app.llm` | LLM_CALL_PURGE | `back/app/llm/privileges.rs:7` |
| `DEFINITIONS` | `app.llm` | LLM_MODEL_ACCESS | `back/app/llm/privileges.rs:8` |
| `DEFINITIONS` | `app.llm` | LLM_MODEL_EDIT | `back/app/llm/privileges.rs:9` |
| `DEFINITIONS` | `app.llm` | LLM_PROFILE_ACCESS | `back/app/llm/privileges.rs:10` |
| `DEFINITIONS` | `app.llm` | LLM_PROFILE_EDIT | `back/app/llm/privileges.rs:11` |
| `DEFINITIONS` | `app.llm` | LLM_PROVIDER_ACCESS | `back/app/llm/privileges.rs:12` |
| `DEFINITIONS` | `app.llm` | LLM_PROVIDER_EDIT | `back/app/llm/privileges.rs:13` |
| `DEFINITIONS` | `app.mcp` | MCP_API_ACCESS | `back/app/mcp/privileges.rs:1` |
| `DEFINITIONS` | `app.memory` | MEMORY_ACCESS | `back/app/memory/privileges.rs:2` |
| `DEFINITIONS` | `app.memory` | MEMORY_ADMIN | `back/app/memory/privileges.rs:3` |
| `DEFINITIONS` | `app.memory` | MEMORY_CONFIG_ACCESS | `back/app/memory/privileges.rs:4` |
| `DEFINITIONS` | `app.memory` | MEMORY_CONFIG_EDIT | `back/app/memory/privileges.rs:5` |
| `DEFINITIONS` | `app.memory` | MEMORY_EDIT | `back/app/memory/privileges.rs:6` |
| `DEFINITIONS` | `app.memory` | MEMORY_ACCESS | `back/app/memory/privileges.rs:8` |
| `DEFINITIONS` | `app.memory` | MEMORY_EDIT | `back/app/memory/privileges.rs:8` |
| `DEFINITIONS` | `app.memory` | MEMORY_ADMIN | `back/app/memory/privileges.rs:8` |
| `DEFINITIONS` | `app.messenger` | MESSAGING_CONFIG_ACCESS | `back/app/messenger/privileges.rs:1` |
| `DEFINITIONS` | `app.messenger` | MESSAGING_CONFIG_EDIT | `back/app/messenger/privileges.rs:1` |
| `DEFINITIONS` | `app.plugin` | PLUGIN_ACCESS | `back/app/plugin/privileges.rs:1` |
| `DEFINITIONS` | `app.plugin` | PLUGIN_EDIT | `back/app/plugin/privileges.rs:1` |
| `DEFINITIONS` | `app.process` | PROCESS_ADMIN | `back/app/process/privileges.rs:2` |
| `DEFINITIONS` | `app.process` | PROCESS_CONFIG_ACCESS | `back/app/process/privileges.rs:3` |
| `DEFINITIONS` | `app.process` | PROCESS_CONFIG_EDIT | `back/app/process/privileges.rs:4` |
| `DEFINITIONS` | `app.process` | PROCESS_EDIT | `back/app/process/privileges.rs:5` |
| `DEFINITIONS` | `app.process` | PROCESS_LAUNCH | `back/app/process/privileges.rs:6` |
| `DEFINITIONS` | `app.process` | PROCESS_READ | `back/app/process/privileges.rs:7` |
| `DEFINITIONS` | `app.project` | PROJECT_ACCESS | `back/app/project/privileges.rs:2` |
| `DEFINITIONS` | `app.project` | PROJECT_ADMIN | `back/app/project/privileges.rs:3` |
| `DEFINITIONS` | `app.project` | PROJECT_COMMENT | `back/app/project/privileges.rs:4` |
| `DEFINITIONS` | `app.project` | PROJECT_CONFIG_EDIT | `back/app/project/privileges.rs:5` |
| `DEFINITIONS` | `app.project` | PROJECT_EDIT | `back/app/project/privileges.rs:6` |
| `DEFINITIONS` | `app.services` | PERMISSION_ACCESS | `back/app/services/privileges.rs:2` |
| `DEFINITIONS` | `app.services` | PERMISSION_DECIDE | `back/app/services/privileges.rs:3` |
| `DEFINITIONS` | `app.services` | PERMISSION_REVOKE | `back/app/services/privileges.rs:4` |
| `DEFINITIONS` | `app.services` | SERVICE_ACCESS | `back/app/services/privileges.rs:5` |
| `DEFINITIONS` | `app.services` | SERVICE_EDIT | `back/app/services/privileges.rs:6` |
| `DEFINITIONS` | `app.skill` | SKILL_ACCESS | `back/app/skill/privileges.rs:1` |
| `DEFINITIONS` | `app.skill` | SKILL_ASSIGN | `back/app/skill/privileges.rs:1` |
| `DEFINITIONS` | `app.skill` | SKILL_EDIT | `back/app/skill/privileges.rs:1` |
| `DEFINITIONS` | `app.topic` | TOPIC_ACCESS | `back/app/topic/privileges.rs:1` |
| `DEFINITIONS` | `app.topic` | TOPIC_EDIT | `back/app/topic/privileges.rs:1` |
| `DEFINITIONS` | `app.voice` | VOICE_CONFIG_ACCESS | `back/app/voice/privileges.rs:2` |
| `DEFINITIONS` | `app.voice` | VOICE_CONFIG_EDIT | `back/app/voice/privileges.rs:3` |
| `DEFINITIONS` | `app.voice` | VOICE_HISTORY_ACCESS | `back/app/voice/privileges.rs:4` |
| `DEFINITIONS` | `app.voice` | VOICE_HISTORY_CONTROL | `back/app/voice/privileges.rs:5` |
| `DEFINITIONS` | `app.work` | WORK_ACCESS | `back/app/work/privileges.rs:2` |
| `DEFINITIONS` | `app.work` | WORK_CONFIG_ACCESS | `back/app/work/privileges.rs:3` |
| `DEFINITIONS` | `app.work` | WORK_CONFIG_EDIT | `back/app/work/privileges.rs:4` |
| `DEFINITIONS` | `app.work` | WORK_EDIT | `back/app/work/privileges.rs:5` |
| `DEFINITIONS` | `app.work` | WORK_PURGE | `back/app/work/privileges.rs:6` |
| `DEFINITIONS` | `bridge.mail` | MAIL_ACCESS | `back/bridge/mail/privileges.rs:1` |
| `DEFINITIONS` | `bridge.mail` | MAIL_EDIT | `back/bridge/mail/privileges.rs:1` |
| `DEFINITIONS` | `core.authorize` | READ_PRIVILEGE | `back/core/authorize/privileges.rs:1` |
| `DEFINITIONS` | `core.authorize` | MANAGE_PRIVILEGE | `back/core/authorize/privileges.rs:2` |
| `DEFINITIONS` | `core.authorize` | READ_ROLE | `back/core/authorize/privileges.rs:3` |
| `DEFINITIONS` | `core.authorize` | MANAGE_ROLE | `back/core/authorize/privileges.rs:4` |
| `DEFINITIONS` | `core.authorize` | READ_ASSIGNMENT | `back/core/authorize/privileges.rs:5` |
| `DEFINITIONS` | `core.authorize` | MANAGE_ASSIGNMENT | `back/core/authorize/privileges.rs:6` |
| `DEFINITIONS` | `core.params` | PARAMS_ACCESS | `back/core/params/privileges.rs:2` |
| `DEFINITIONS` | `core.params` | PARAMS_EDIT | `back/core/params/privileges.rs:3` |
| `DEFINITIONS` | `core.params` | LANGUAGE_CONFIG_ACCESS | `back/core/params/privileges.rs:4` |
| `DEFINITIONS` | `core.params` | LANGUAGE_CONFIG_EDIT | `back/core/params/privileges.rs:5` |
| `DEFINITIONS` | `core.params` | SEARCH_CONFIG_ACCESS | `back/core/params/privileges.rs:6` |
| `DEFINITIONS` | `core.params` | SEARCH_CONFIG_EDIT | `back/core/params/privileges.rs:7` |
| `DEFINITIONS` | `core.params` | INSTRUCTION_CONFIG_ACCESS | `back/core/params/privileges.rs:8` |
| `DEFINITIONS` | `core.params` | INSTRUCTION_CONFIG_EDIT | `back/core/params/privileges.rs:9` |
| `DEFINITIONS` | `core.params` | LOG_CONFIG_ACCESS | `back/core/params/privileges.rs:10` |
| `DEFINITIONS` | `core.params` | LOG_CONFIG_EDIT | `back/core/params/privileges.rs:11` |
| `DEFINITIONS` | `core.team` | TEAM_ACCESS | `back/core/team/privileges.rs:1` |
| `DEFINITIONS` | `core.team` | TEAM_EDIT | `back/core/team/privileges.rs:1` |
| `DEFINITIONS` | `core.team` | TEAM_MEMBERS_EDIT | `back/core/team/privileges.rs:1` |
| `DEFINITIONS` | `core.user` | READ_USER | `back/core/user/privileges.rs:1` |
| `DEFINITIONS` | `core.user` | CREATE_USER | `back/core/user/privileges.rs:1` |
| `DEFINITIONS` | `core.user` | UPDATE_USER | `back/core/user/privileges.rs:1` |
| `DEFINITIONS` | `core.user` | DELETE_USER | `back/core/user/privileges.rs:1` |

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
| `/connection/mail` | `app/connection` | `front/app/connection/pages/legacy-mail.vue` |
| `/connection/oauth-callback` | `app/connection` | `front/app/connection/pages/oauth-callback.vue` |
| `/connection/permissions` | `app/connection` | `front/app/connection/pages/legacy-permissions.vue` |
| `/connection/personal` | `app/connection` | `front/app/connection/pages/legacy-personal.vue` |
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
| `/mail` | `app/connection` | `front/app/connection/pages/mail.vue` |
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

- Settings déclarés : 27.
- Variables dans `.env.example` : 55.
- Settings sans entrée `.env.example` : `CRITICAL`, `DEBUG`, `ERROR`, `GALARIS_MEMORY_ROOT`, `INFO`, `SUCCESS`, `TRACE`, `WARNING`.
- Entrées `.env.example` sans champ direct dans `Settings` : `AGENT_MCP_CONVERSATION_MOUNT_CONCURRENCY`, `AGENT_MCP_MOUNT_CONCURRENCY`, `BACK_ALLOWED_HOSTS`, `BROWSER_EXECUTOR_CPUS`, `BROWSER_EXECUTOR_MEMORY_LIMIT`, `BROWSER_RENDER_TIMEOUT_SECONDS`, `CLAUDE_MAX_PROCESSES`, `CONVERSATION_WORKER_CONCURRENCY`, `DB_PROBE_TIMEOUT_SECONDS`, `DEV_DEBUGPY_PORT`, `DEV_HOST_USER_ID`, `PLUGIN_CATALOG_DIRECTORY`, `PLUGIN_CATALOG_REMOTE_PUBLIC_KEY`, `PLUGIN_CATALOG_REMOTE_URL`, `PLUGIN_EXECUTABLE_PUBLISHERS`, `PLUGIN_TRUSTED_PUBLISHERS`, `POSTGRES_MODE`, `PROCESS_PYTHON_RUNNER_TOKEN`, `PROCESS_PYTHON_RUNNER_URL`, `SSH_EXECUTOR_CPUS`, `SSH_EXECUTOR_ENABLED`, `SSH_EXECUTOR_MEMORY_LIMIT`, `TZ`, `WEBRTC_ICE_URLS`, `WEBRTC_TURN_CPUS`, `WEBRTC_TURN_HOST`, `WEBRTC_TURN_IMAGE`, `WEBRTC_TURN_MAX_PORT`, `WEBRTC_TURN_MEMORY_LIMIT`, `WEBRTC_TURN_MIN_PORT`, `WEBRTC_TURN_MODE`, `WEBRTC_TURN_PORT`, `WEBRTC_TURN_RELAY_IP`, `WEBRTC_TURN_RELAY_IP_RESOLVED`, `WEBRTC_TURN_SHARED_SECRET`, `WEBRTC_TURN_TTL_SECONDS`.
