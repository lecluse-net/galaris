//! Assembles the Rust backend modules for the current process interface.

use std::io;
use std::path::Path;
use std::sync::Arc;

use galaris_process::remote_python::RemotePythonRunner;

use galaris_database::{Postgres, Settings, Transaction};
use galaris_dbadmin::native_action::{self, Catalogue};
use galaris_dbadmin::native_data;
use galaris_llm::StreamMode;
use galaris_runtime_protocol::failure_journal::{FailureReceipt, PreparedFailure, PreparedTrace};
use galaris_runtime_protocol::http_transport;
use galaris_services::{mcp_stdio, mcp_streamable};

mod agent_mcp_http;
mod agent_browse_http;
mod agent_create_http;
mod agent_update_http;
mod backup_cli;
mod browser_voice_loop;
mod chat_activity_http;
mod chat_agent_avatar_http;
mod chat_deep_read_http;
mod chat_choice_http;
mod chat_dictation_http;
mod chat_emoji_http;
mod chat_inbox_http;
mod chat_message_speech_http;
mod chat_push_http;
mod chat_read_http;
mod chat_read_marker_http;
mod chat_recipients_http;
mod chat_resource_previews_http;
mod chat_room_create_http;
mod chat_voice_call_http;
mod chat_write_http;
#[cfg(test)]
mod chat_document_owner_tests;
mod connection_function_http;
mod connection_management_http;
mod conversation_round_http;
mod dashboard_http;
mod dbadmin_operator;
mod document_plugin_http;
mod documentation_cli;
mod execution_retirement;
mod memory_inline_content;
mod memory_snapshot_normalization;
mod native_worker_thread;
mod file_storage_composition;
mod harness_status_http;
mod harness_selection_http;
mod goal_category_write_http;
mod goal_detail_http;
mod goal_page_http;
mod llm_calls_http;
mod llm_openai_models_http;
mod llm_budget_http;
mod llm_profile_http;
mod personal_speech_http;
mod personal_llm_preferences_http;
mod personal_transcription_http;
mod process_chat_choice_delivery;
mod process_execution_http;
mod responses_gateway_http;
mod service_action_authorization_http;
mod service_permission_catalog_http;
mod messenger_permission_http;
mod service_definition_update_http;
mod service_detail_http;
mod service_params_write_http;
mod skill_read_http;
mod skill_authorization_http;
mod signed_chat_gateway_http;
mod signed_provider_admin_http;
mod standalone_chat_media;
mod standalone_chat_documentation;
#[path = "app/topic/standalone_conversation_classification.rs"]
mod standalone_conversation_classification;
mod standalone_topic_worker;
mod standalone_managed_provision_worker;
mod standalone_plan_worker;
mod standalone_process_worker;
mod standalone_task_worker;
mod standalone_wakeup;
mod task_activity_http;
mod task_archival_http;
mod task_budget_http;
mod task_cancel_http;
mod task_children_http;
mod task_costs_http;
mod task_create_http;
mod task_detail_http;
mod task_force_http;
mod task_recent_http;
mod task_recover_http;
mod task_retry_http;
mod task_run_http;
mod task_tree_http;
mod team_read_http;
mod team_write_http;
mod topic_catalogue_http;
mod topic_catalogue_list_http;

#[path = "core/server.rs"]
mod server;
#[path = "core/release_evidence.rs"]
mod release_evidence;
#[path = "app/topic/reference.rs"]
mod topic_reference;
#[path = "app/topic/catalogue_read.rs"]
mod topic_catalogue_read;
#[path = "app/topic/catalogue_analytics.rs"]
mod topic_catalogue_analytics;

struct FailureWriter;

impl galaris_llm::call_lifecycle::FailureWriter for FailureWriter {
    fn record<'a>(
        tx: &'a mut Transaction<'_, Postgres>,
        settings: &'a Settings,
        prepared: PreparedFailure,
        merge: &'a mut dyn FnMut(String) -> Result<Option<PreparedTrace>, String>,
    ) -> impl Future<Output = Result<FailureReceipt, String>> + 'a {
        async move { galaris_incident::record(tx, settings, prepared, merge).await }
    }
}

fn native_action_catalogue() -> Result<Catalogue, String> {
    let mut catalogue = Catalogue::default();
    memory_snapshot_normalization::register(&mut catalogue)?;
    execution_retirement::register(&mut catalogue)?;
    memory_inline_content::register(&mut catalogue)?;
    file_storage_composition::register(&mut catalogue)?;
    galaris_authorize::dbadmin::register_actions(&mut catalogue)?;
    galaris_agent::dbadmin::register(&mut catalogue)?;
    galaris_chat::dbadmin::register(&mut catalogue)?;
    galaris_connection::dbadmin::register(&mut catalogue)?;
    galaris_document::dbadmin::register(&mut catalogue)?;
    galaris_goal::dbadmin::register(&mut catalogue)?;
    galaris_hermes::dbadmin::register_action(&mut catalogue)?;
    galaris_llm::journal_dbadmin::register(&mut catalogue)?;
    galaris_llm::profile_dbadmin::register(&mut catalogue)?;
    galaris_mail::dbadmin::register(&mut catalogue)?;
    galaris_memory::dbadmin::register(&mut catalogue)?;
    galaris_messenger::dbadmin::register_actions(&mut catalogue)?;
    galaris_process::document_format_action::register(&mut catalogue)?;
    galaris_services::dbadmin::register_actions(&mut catalogue)?;
    galaris_share::register_actions(&mut catalogue)?;
    galaris_skill::dbadmin::register_actions(&mut catalogue)?;
    galaris_task::editorial_migration::register(&mut catalogue)?;
    Ok(catalogue)
}

fn standalone_action_catalogue() -> Result<Catalogue, String> {
    let mut catalogue = native_action_catalogue()?;
    galaris_process::legacy_definition_storage::register(&mut catalogue)?;
    Ok(catalogue)
}

fn native_data_catalogue() -> Result<native_data::Catalogue, String> {
    use galaris_file_share::catalogue_root_titles as file_catalogue_titles;

    let mut catalogue = native_data::Catalogue::default();
    galaris_authorize::dbadmin::register_data(&mut catalogue)?;
    galaris_agent::dbadmin::register_reconcilers(&mut catalogue, project_initial_assistant)?;
    galaris_calendar::dbadmin::register_data(&mut catalogue)?;
    galaris_params::dbadmin::register(&mut catalogue)?;
    galaris_llm::dbadmin::register_data(&mut catalogue)?;
    galaris_dream::dbadmin::register(&mut catalogue)?;
    galaris_document::dbadmin::register_reconcilers(&mut catalogue)?;
    galaris_document::dbadmin::register_current_summaries(&mut catalogue, document_plugin_http::load_summary_formats)?;
    galaris_harnesses::dbadmin::register(&mut catalogue)?;
    galaris_hermes::dbadmin::register_data(&mut catalogue)?;
    galaris_memory::dbadmin::register_reconcilers(&mut catalogue)?;
    galaris_messenger::dbadmin::register(&mut catalogue)?;
    galaris_process::run_participants::register(&mut catalogue)?;
    galaris_process::document_analysis_migration::register(&mut catalogue)?;
    galaris_process::technical_retirement::register(&mut catalogue)?;
    galaris_services::dbadmin::register_builtin_datasets(&mut catalogue)?;
    galaris_skill::dbadmin::register(&mut catalogue)?;
    galaris_services::dbadmin::register_reconcilers(&mut catalogue)?;
    catalogue.register_reconciler(
        file_catalogue_titles::GROUP, file_catalogue_titles::KEY, file_catalogue_titles::DEPENDENCIES, true,
        async |ctx| {
            file_catalogue_titles::reconcile_compiled(ctx.database).await?;
            (ctx.report)(native_data::ReconcileEvent::Progress)
        },
    )?;
    catalogue.register_reconciler(
        "core.storage", galaris_storage::dbadmin::DISK_IDENTITY, &[], true,
        async |ctx| galaris_storage::dbadmin::verify_disk(ctx.database, ctx.file_root).await,
    )?;
    catalogue.register_reconciler(
        "core.storage", galaris_storage::dbadmin::PENDING_PURGES,
        &[galaris_storage::dbadmin::DISK_IDENTITY], false,
        async |ctx| galaris_storage::dbadmin::resume_pending_purges(ctx.database, ctx.file_root, |deferred| {
            for file in deferred {
                (ctx.report)(native_data::ReconcileEvent::Notice { object: file.id, message: file.reason })?;
            }
            (ctx.report)(native_data::ReconcileEvent::Progress)
        }).await,
    )?;
    Ok(catalogue)
}

fn standalone_data_catalogue() -> Result<native_data::Catalogue, String> {
    let mut catalogue = native_data_catalogue()?;
    galaris_messenger::contact_memory_reconcile::register(&mut catalogue)?;
    Ok(catalogue)
}

fn project_initial_assistant(
    connection: &mut galaris_database::PgConnection, agent_id: i32,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>> {
    Box::pin(async move {
        galaris_document::account_creation::project_new_agent(connection, agent_id).await
            .map_err(|error| {
                let code = error.as_database_error().and_then(|error| error.code());
                format!("project document access for the initial assistant: SQLSTATE {}", code.as_deref().unwrap_or("unknown"))
            })?;
        galaris_goal::retrospective::initialize(connection, agent_id, |connection, goal, owner, title| {
            Box::pin(galaris_document::goal_tracking::create_empty(connection, goal, owner, title))
        }).await
    })
}

fn project_created_agent(
    connection: &mut galaris_database::PgConnection, agent_id: i32,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>> {
    fn stage(operation: &'static str, error: galaris_database::Error) -> String {
        let code = error.as_database_error().and_then(|error| error.code());
        format!("{operation}: SQLSTATE {}", code.as_deref().unwrap_or("unknown"))
    }

    Box::pin(async move {
        galaris_services::dbadmin::seed_new_agent_connections(connection, agent_id).await
            .map_err(|error| stage("seed integrated connections", error))?;
        galaris_skill::agent_defaults::seed_internal_agent(connection, agent_id).await
            .map_err(|error| stage("seed initial skills", error))?;
        project_initial_assistant(connection, agent_id).await?;
        let goal = galaris_goal::retrospective::initial_identity(connection, agent_id).await
            .map_err(|error| stage("find the initial goal", error))?
            .ok_or("The new Agent has no initial Goal projection")?;
        galaris_memory::agent_change_jobs::enqueue_agent_update(connection, agent_id).await
            .map_err(|error| stage("enqueue Agent memory refresh", error))?;
        galaris_memory::goal_change_jobs::enqueue_goal_update(connection, &goal).await
            .map_err(|error| stage("enqueue Goal memory refresh", error))?;
        Ok(())
    })
}

fn project_updated_agent(
    connection: &mut galaris_database::PgConnection, agent_id: i32,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>> {
    let stage = |operation: &'static str, error: galaris_database::Error| {
        let code = error.as_database_error().and_then(|error| error.code());
        format!("{operation}: SQLSTATE {}", code.as_deref().unwrap_or("unknown"))
    };
    Box::pin(async move {
        galaris_skill::agent_defaults::seed_internal_agent(connection, agent_id).await
            .map_err(|error| stage("refresh internal Agent skills", error))?;
        galaris_memory::agent_change_jobs::enqueue_agent_update(connection, agent_id).await
            .map_err(|error| stage("enqueue Agent memory refresh", error))?;
        Ok(())
    })
}

async fn prepare_compiled_data(database: Settings) -> Result<(), String> {
    let catalogue = standalone_data_catalogue()?;
    let actions = standalone_action_catalogue()?;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .map_err(|_| "ENCRYPTION_MASTER_KEY is required for native startup")?;
    let is_dev = std::env::var("APP_ENV").as_deref() == Ok("dev");
    // Match the existing deployment validator's Python strip() semantics.
    let stripped = master.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c));
    if master.is_empty() || (!is_dev && stripped.chars().count() < 32) {
        return Err("ENCRYPTION_MASTER_KEY does not meet the native startup requirements".into());
    }
    let scrub = |error: &str| database.scrub_secrets(&error.replace(&master, "***"));
    let receipt = galaris_dbadmin::bootstrap::prepare(
        &actions,
        &catalogue,
        database.clone(),
        Path::new("/data/files"),
        |key, event| {
            if let native_data::ReconcileEvent::Notice { object, message } = event {
                eprintln!("Native DbAdmin notice {}", serde_json::json!({
                    "contribution": key, "object": scrub(&object), "message": scrub(&message),
                }));
            }
            Ok(())
        },
    ).await.map_err(|error| format!("native DbAdmin bootstrap at {}:{}: {}", file!(), line!(), scrub(&error)))?;
    let receipt = serde_json::to_string(&receipt).map_err(|_| "encode native DbAdmin bootstrap receipt")?;
    eprintln!("Native DbAdmin bootstrap {receipt}");
    let docs = documentation_cli::refresh(&database, None).await
        .map_err(|error| format!("native documentation bootstrap at {}:{}: {}", file!(), line!(), scrub(&error)))?;
    let docs = serde_json::to_string(&docs).map_err(|_| "encode native documentation bootstrap receipt")?;
    eprintln!("Native documentation bootstrap {docs}");
    Ok(())
}

fn standalone_routes(
    reader: galaris_database::PgPool,
    writer: galaris_database::PgPool,
    settings: &Settings,
    schedule_tasks: bool,
    schedule_conversations: bool,
    deep: galaris_conversation::standalone_deep::Runtime,
    process_runner: Option<Arc<RemotePythonRunner>>,
    voice_notices: tokio::sync::broadcast::Sender<galaris_http::ChatCallNotice>,
) -> Result<galaris_http::ApplicationRoutes, String> {
    let plugin_policy = galaris_plugin::document_projection::HostPolicy::from_distribution()?;
    let documents = document_plugin_http::router(reader.clone(), writer.clone(), plugin_policy.clone())?;
    let dashboard = dashboard_http::router(reader.clone());
    let agent_api = galaris_http::ApplicationReads::new(reader.clone());
    let agents = agent_browse_http::router(reader.clone())
        .merge(agent_create_http::router(agent_api.clone(), writer.clone(), project_created_agent))
        .merge(agent_update_http::router(
            agent_api, writer.clone(), project_updated_agent, settings.clone(),
            |transaction, settings, agent| Box::pin(
                galaris_document::sharing_inheritance::project_agent_manager_change(transaction, settings, agent),
            ),
        ));
    let send = if schedule_conversations {
        Some(chat_write_http::admission_method_with_deep(
            galaris_http::ApplicationReads::new(reader.clone()), writer.clone(), settings.clone(),
            Arc::new(standalone_chat_media::ManagedDocumentPng),
            deep.clone(),
        ))
    } else {
        None
    };
    let voice = chat_voice_call_http::Runtime::new(
        galaris_http::ApplicationReads::new(reader.clone()),
        writer.clone(),
        settings.clone(),
        Arc::new(move |notice| {
            use chat_voice_call_http::CallStatus as Voice;
            use galaris_http::ChatCallStatus as Chat;
            let _ = voice_notices.send(galaris_http::ChatCallNotice {
                room_id: notice.room_id,
                call_id: notice.call_id,
                status: match notice.status {
                    Voice::Active => Chat::Active,
                    Voice::Stopping => Chat::Stopping,
                    Voice::Ended => Chat::Ended,
                },
            });
        }),
    );
    let room_checks = galaris_chat::standalone_room_create::ContextChecks {
        topic: |transaction, topic| Box::pin(topic_reference::lock_live(transaction, topic)),
        lock_document: |transaction| Box::pin(
            galaris_document::conversation_access::DocumentAccess::lock_sharing(transaction),
        ),
        document: |transaction, requester, manages_all, agent, document| Box::pin(async move {
            use galaris_chat::standalone_room_create::DocumentVerdict;
            use galaris_document::conversation_access::{DocumentAccess, Verdict};
            Ok(match DocumentAccess::check(transaction, requester, manages_all, agent, document).await? {
                Verdict::Missing => DocumentVerdict::Missing,
                Verdict::HumanDenied => DocumentVerdict::HumanDenied,
                Verdict::AgentDenied => DocumentVerdict::AgentDenied,
                Verdict::Allowed => DocumentVerdict::Allowed,
            })
        }),
    };
    let create_room = chat_room_create_http::method(
        galaris_http::ApplicationReads::new(reader.clone()), writer.clone(), settings.clone(), room_checks,
    );
    let mut chat = chat_read_http::router_with_writes(reader.clone(), send, Some(create_room))
        .merge(chat_activity_http::router(reader.clone()))
        .merge(chat_agent_avatar_http::router(reader.clone()))
        .merge(chat_deep_read_http::router(reader.clone()))
        .merge(chat_emoji_http::router(reader.clone(), writer.clone()))
        .merge(chat_inbox_http::router(reader.clone()))
        .merge(chat_push_http::router(reader.clone(), writer.clone()))
        .merge(chat_recipients_http::router(reader.clone()))
        .merge(chat_read_marker_http::router(galaris_http::ApplicationReads::new(reader.clone()), writer.clone()))
        .merge(chat_message_speech_http::router(reader.clone()))
        .merge(chat_resource_previews_http::router(reader.clone()))
        .merge(chat_choice_http::router(reader.clone(), writer.clone(), Settings::from_environment()?))
        .merge(chat_dictation_http::router(reader.clone(), writer.clone(), Settings::from_environment()?))
        .merge(chat_voice_call_http::router(voice.clone()));
    if schedule_conversations {
        chat = chat.merge(chat_write_http::draft_router_with_attachments(
            galaris_http::ApplicationReads::new(reader.clone()), writer.clone(), Settings::from_environment()?,
            Arc::new(standalone_chat_media::ManagedDocumentPng),
        ));
        chat = chat.merge(chat_write_http::control_router(
            galaris_http::ApplicationReads::new(reader.clone()), writer.clone(), Settings::from_environment()?,
        ));
        chat = chat.merge(chat_write_http::deep_stop_router(
            galaris_http::ApplicationReads::new(reader.clone()), writer.clone(), settings.clone(), deep,
        ));
    }
    let mcp = agent_mcp_http::router(reader.clone());
    let harness_status = harness_status_http::router(reader.clone());
    let harness_selection = harness_selection_http::router(reader.clone(), writer.clone());
    let goals = goal_detail_http::router(reader.clone())
        .merge(goal_page_http::router(reader.clone()))
        .merge(goal_category_write_http::router(galaris_http::ApplicationReads::new(reader.clone()), writer.clone()));
    let teams = team_read_http::router(reader.clone()).merge(team_write_http::router(
        reader.clone(), writer.clone(), Settings::from_environment()?,
        |tx, settings, team, member| Box::pin(galaris_document::team_access::project_team_access(
            tx, settings, team, member,
        )),
    ));
    let skills = skill_read_http::router(reader.clone(), writer.clone())
        .merge(skill_authorization_http::router(reader.clone(), writer.clone()));
    let llm_calls = llm_calls_http::router(reader.clone());
    let llm_openai_models = llm_openai_models_http::router(reader.clone());
    let llm_budgets = llm_budget_http::router(reader.clone());
    let responses_gateway = responses_gateway_http::router(
        reader.clone(), writer.clone(), Settings::from_environment()?,
    );
    let conversation_round = conversation_round_http::router(reader.clone());
    let speech = personal_speech_http::router(reader.clone()).merge(
        personal_transcription_http::router(reader.clone(), writer.clone(), Settings::from_environment()?),
    );
    let task_api = galaris_http::ApplicationReads::new(reader.clone());
    let catalogue_revocations = galaris_plugin::admin::CatalogueRevocations::from_distribution();
    let provider_encryption = galaris_http::deployment_encryption();
    let signed_chat_gateway = signed_chat_gateway_http::router(
        task_api.clone(), writer.clone(), settings.clone(), plugin_policy.clone(),
        catalogue_revocations.clone(), provider_encryption.clone(),
    );
    let signed_provider_admin = signed_provider_admin_http::router(
        task_api.clone(), writer.clone(), plugin_policy.clone(), catalogue_revocations, provider_encryption,
    );
    let topic_catalogue = topic_catalogue_http::router(task_api.clone())
        .merge(topic_catalogue_list_http::router(task_api.clone(), plugin_policy));
    let llm_profiles = llm_profile_http::router(task_api.clone(), writer.clone());
    let personal_llm_preferences = personal_llm_preferences_http::router(task_api.clone(), writer.clone());
    let service_authorizations = service_action_authorization_http::router(task_api.clone(), writer.clone());
    let messenger_permissions = messenger_permission_http::router(task_api.clone());
    let service_permission_catalog = service_permission_catalog_http::router(task_api.clone());
    let service_management = service_detail_http::router(task_api.clone());
    let service_params_write = service_params_write_http::router(task_api.clone(), writer.clone());
    let service_definition_update = service_definition_update_http::router(
        task_api.clone(), writer.clone(), settings.clone(),
        |transaction, settings, service| Box::pin(
            galaris_file_share::catalogue_root_titles::reconcile_service_in(transaction, settings, service),
        ),
    );
    let connection_functions = connection_function_http::router(task_api.clone(), writer.clone());
    let connection_management = connection_management_http::router(task_api.clone());
    let processes = process_execution_http::router(task_api.clone(), writer.clone(), process_runner);
    let tasks = task_recent_http::router(reader.clone())
        .merge(task_activity_http::router(reader.clone()))
        .merge(task_budget_http::router(reader.clone()))
        .merge(task_costs_http::router(reader.clone()))
        .merge(task_create_http::router(task_api.clone(), writer.clone()))
        .merge(task_cancel_http::router(task_api.clone(), writer.clone()))
        .merge(task_force_http::router(task_api.clone(), writer.clone()))
        .merge(task_recover_http::router(task_api.clone(), writer.clone()))
        .merge(task_retry_http::router(task_api.clone(), writer.clone(), schedule_tasks))
        .merge(task_run_http::router(task_api.clone(), writer.clone(), schedule_tasks))
        .merge(task_tree_http::router(task_api.clone(), writer.clone()))
        .merge(task_archival_http::router(task_api, writer.clone()))
        .merge(task_detail_http::router(reader.clone()))
        .merge(task_children_http::router(reader.clone()));
    let refresh_assistant: galaris_http::RegistrationObserver = |connection, _user_id| {
        Box::pin(galaris_agent::defaults::ensure_initial_assistant(connection, project_initial_assistant))
    };
    let assignment_write = galaris_http::assignment_write_router(
        galaris_http::ApplicationReads::new(reader.clone()), writer.clone(), Some(refresh_assistant),
    );
    let profile_write = galaris_http::user_profile_write_router(
        galaris_http::ApplicationReads::new(reader.clone()), writer.clone(), Some(refresh_assistant),
    );
    let role_write = galaris_http::role_write_router(
        galaris_http::ApplicationReads::new(reader.clone()), writer.clone(),
        Some(|connection| Box::pin(galaris_agent::defaults::ensure_initial_assistant(connection, project_initial_assistant))),
    );
    let admin_account = galaris_http::user_admin_account_router(
        galaris_http::ApplicationReads::new(reader.clone()), writer.clone(),
        |connection, user_id, active| Box::pin(galaris_document::account_creation::project_user_activation(connection, user_id, active)),
        Some(refresh_assistant),
        personal_llm_preferences_http::write_admin_section,
    );
    let admin_creation = galaris_http::user_admin_creation_router(
        galaris_http::ApplicationReads::new(reader.clone()), writer.clone(), settings.clone(),
        |tx, settings, actor, user, teams, managed| Box::pin(async move {
            use galaris_team::write::Rejection;
            use galaris_user::admin_creation::TeamError;
            galaris_team::write::initial_user_access(
                tx, settings, actor, user, teams, managed,
                |tx, settings, team, member| Box::pin(galaris_document::team_access::project_team_access(
                    tx, settings, team, member,
                )),
            ).await.map_err(|error| match error {
                Rejection::MissingTeam => TeamError::Missing,
                Rejection::InvalidManager => TeamError::InvalidManager,
                Rejection::Database(error) => TeamError::Database(error),
                _ => TeamError::Database(galaris_database::Error::Protocol("initial Team access failed".into())),
            })
        }),
        |connection, user_id| Box::pin(galaris_document::account_creation::project_new_active_user(connection, user_id)),
        personal_llm_preferences_http::write_admin_section,
        Some(refresh_assistant),
    );
    let invite = galaris_http::invitation_router(
        writer.clone(),
        |connection, user_id| Box::pin(galaris_document::account_creation::project_activated_user(connection, user_id)),
        Some(refresh_assistant),
    );
    let signup = galaris_http::signup_router(
        reader, writer,
        |connection, user_id| Box::pin(galaris_document::account_creation::project_new_active_user(connection, user_id)),
        Some(refresh_assistant),
    );
    let routes = documents
        .merge(signup)
        .merge(invite)
        .merge(assignment_write)
        .merge(profile_write)
        .merge(role_write)
        .merge(admin_account)
        .merge(admin_creation)
        .merge(dashboard)
        .merge(agents)
        .merge(mcp)
        .merge(harness_status)
        .merge(harness_selection)
        .merge(goals)
        .merge(tasks)
        .merge(teams)
        .merge(skills)
        .merge(llm_calls)
        .merge(llm_openai_models)
        .merge(llm_budgets)
        .merge(llm_profiles)
        .merge(personal_llm_preferences)
        .merge(responses_gateway)
        .merge(signed_chat_gateway)
        .merge(signed_provider_admin)
        .merge(service_authorizations)
        .merge(messenger_permissions)
        .merge(service_permission_catalog)
        .merge(topic_catalogue)
        .merge(service_management)
        .merge(service_params_write)
        .merge(service_definition_update)
        .merge(connection_functions)
        .merge(connection_management)
        .merge(conversation_round)
        .merge(speech)
        .merge(chat)
        .merge(processes);
    Ok(galaris_http::ApplicationRoutes::new(routes)
        .with_shutdown(move || async move { voice.shutdown().await }))
}

async fn start_standalone_workers(
    writer: galaris_database::PgPool,
    schedule_tasks: bool,
    schedule_conversations: bool,
    deep: galaris_conversation::standalone_deep::Runtime,
    process_runner: Option<Arc<RemotePythonRunner>>,
) -> Result<Option<galaris_http::ApplicationWorker>, String> {
    let process_settings = Settings::from_environment()?;
    let mut plugin = document_plugin_http::start_revocations(writer.clone()).await?;
    let mut scheduler = if schedule_tasks {
        match standalone_task_worker::start_scheduler() {
            Ok(scheduler) => Some(scheduler),
            Err(error) => {
                if let Some(plugin) = plugin.take() {
                    plugin.abort();
                    let _ = plugin.await;
                }
                return Err(error);
            }
        }
    } else {
        None
    };
    let mut conversations = if schedule_conversations {
        let settings = process_settings.clone();
        match native_worker_thread::LocalWorker::spawn(
            "galaris-standalone-conversation",
            "standalone Conversation scheduler",
            move |stop| async move {
                let pool = settings.write_pool(
                    "galaris-standalone-conversation", 4, std::time::Duration::from_secs(5),
                )?;
                let documentation = standalone_chat_documentation::ShippedCatalogue::new(settings.clone());
                tokio::try_join!(
                    galaris_conversation::standalone_round::run_loop_with_resources(
                        pool.clone(), settings.clone(), stop.clone(), &standalone_chat_media::ManagedDocumentPng, &documentation,
                    ),
                    standalone_topic_worker::run_loop(pool, settings, stop),
                ).map(|_| ())
            },
        ) {
            Ok(worker) => Some(worker),
            Err(error) => {
                if let Some(plugin) = plugin.take() {
                    plugin.abort();
                    let _ = plugin.await;
                }
                return Err(error);
            }
        }
    } else {
        None
    };
    let mut deep_worker = if schedule_conversations && deep.configured() {
        let settings = process_settings.clone();
        match native_worker_thread::LocalWorker::spawn(
            "galaris-standalone-deep", "standalone Deep scheduler",
            move |stop| async move {
                let pool = settings.write_pool(
                    "galaris-standalone-deep", 2, std::time::Duration::from_secs(5),
                )?;
                deep.run(pool, settings, stop).await
            },
        ) {
            Ok(worker) => Some(worker),
            Err(error) => {
                if let Some(plugin) = plugin.take() {
                    plugin.abort();
                    let _ = plugin.await;
                }
                return Err(error);
            }
        }
    } else {
        None
    };
    let (document_stop, document_stop_signal) = tokio::sync::oneshot::channel();
    let mut document_revisions = tokio::spawn(galaris_document::standalone_revision_worker::run(
        writer.clone(), document_stop_signal,
    ));
    let mut managed_harnesses =
        standalone_managed_provision_worker::start(writer.clone(), process_settings.clone());
    let (process_stop, process_stop_signal) = tokio::sync::oneshot::channel();
    let shutdown_seconds = if schedule_tasks || schedule_conversations { 70 }
        else if process_runner.is_some() { 15 } else { 5 };
    let process_encryption = process_runner.as_ref().and_then(|_| galaris_http::deployment_encryption());
    let mut process = tokio::spawn(standalone_process_worker::run(
        writer, process_settings, process_runner, process_encryption, process_stop_signal,
    ));
    Ok(Some(galaris_http::ApplicationWorker::spawn(
        std::time::Duration::from_secs(shutdown_seconds),
        move |stop| async move {
            let mut process_stopped = false;
            let mut document_stopped = false;
            let mut result = tokio::select! {
                _ = stop => Ok(()),
                result = &mut process => {
                    process_stopped = true;
                    result.map_err(|error| error.to_string())
                        .and(Err("native Process worker stopped unexpectedly".into()))
                }
                result = &mut document_revisions => {
                    document_stopped = true;
                    result.map_err(|error| error.to_string())
                        .and(Err("native Document revision worker stopped unexpectedly".into()))
                }
                result = async {
                    match managed_harnesses.as_mut() {
                        Some(worker) => worker.wait().await,
                        None => std::future::pending().await,
                    }
                } => {
                    managed_harnesses = None;
                    result.and(Err("native Harness directory worker stopped unexpectedly".into()))
                }
                result = async {
                    match plugin.as_mut() {
                        Some(plugin) => plugin.await.map_err(|error| error.to_string()),
                        None => std::future::pending().await,
                    }
                } => {
                    plugin = None;
                    result.and(Err("native plugin worker stopped unexpectedly".into()))
                }
                result = async {
                    match scheduler.as_mut() {
                        Some(scheduler) => scheduler.wait().await,
                        None => std::future::pending().await,
                    }
                } => {
                    scheduler = None;
                    result.and(Err("native Task scheduler stopped unexpectedly".into()))
                }
                result = async {
                    match conversations.as_mut() {
                        Some(worker) => worker.wait().await,
                        None => std::future::pending().await,
                    }
                } => {
                    conversations = None;
                    result.and(Err("native Conversation scheduler stopped unexpectedly".into()))
                }
                result = async {
                    match deep_worker.as_mut() {
                        Some(worker) => worker.wait().await,
                        None => std::future::pending().await,
                    }
                } => {
                    deep_worker = None;
                    result.and(Err("native Deep scheduler stopped unexpectedly".into()))
                }
            };
            let _ = process_stop.send(());
            let _ = document_stop.send(());
            if let Some(worker) = managed_harnesses.as_mut() {
                worker.stop();
            }
            if let Some(scheduler) = scheduler.as_ref() {
                scheduler.stop();
            }
            if let Some(worker) = conversations.as_ref() {
                worker.stop();
            }
            if let Some(worker) = deep_worker.as_ref() {
                worker.stop();
            }
            if let Some(plugin) = plugin {
                plugin.abort();
                let _ = plugin.await;
            }
            if let Some(mut scheduler) = scheduler {
                result = result.and(scheduler.wait().await);
            }
            if let Some(mut worker) = conversations {
                result = result.and(worker.wait().await);
            }
            if let Some(mut worker) = deep_worker {
                result = result.and(worker.wait().await);
            }
            if !process_stopped {
                result = result.and(process.await.map_err(|error| error.to_string()));
            }
            if !document_stopped {
                result = result.and(document_revisions.await.map_err(|error| error.to_string()));
            }
            if let Some(mut worker) = managed_harnesses {
                result = result.and(worker.wait().await);
            }
            result
        },
    )))
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let command = args.next();
    if command.as_deref() == Some(std::ffi::OsStr::new("serve")) {
        std::process::exit(server::start(args.collect()));
    }
    if command.as_deref() == Some(std::ffi::OsStr::new("task-execute-native")) {
        std::process::exit(standalone_task_worker::run(args.collect()));
    }
    if command.as_deref() == Some(std::ffi::OsStr::new("documentation")) {
        std::process::exit(documentation_cli::run(args.collect()));
    }
    if command.as_deref() == Some(std::ffi::OsStr::new(galaris_params::internal_secrets::COMMAND)) {
        std::process::exit(galaris_params::internal_secrets::run(args.collect()));
    }
    if command.as_deref() == Some(std::ffi::OsStr::new("release-evidence")) {
        std::process::exit(release_evidence::run(args.collect()));
    }
    if command.as_deref() == Some(std::ffi::OsStr::new(backup_cli::COMMAND)) {
        std::process::exit(backup_cli::run(args.collect()));
    }
    if command.as_deref() == Some(std::ffi::OsStr::new(galaris_code_server::maintenance_preflight::SUBCOMMAND)) {
        let arguments: Vec<_> = args.collect();
        match galaris_code_server::maintenance_preflight::run(&arguments, &mut std::io::stdout().lock()) {
            Ok(()) => std::process::exit(0),
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
    }
    if command.as_deref() == Some(std::ffi::OsStr::new("serve-native-http")) {
        let mut bootstrap = false;
        let mut schedule_tasks = false;
        let mut schedule_conversations = false;
        let mut http_args = Vec::new();
        for argument in args {
            match argument.to_str() {
                Some("--bootstrap-compiled") if !bootstrap => bootstrap = true,
                Some("--task-scheduler") if !schedule_tasks => schedule_tasks = true,
                Some("--conversation-scheduler") if !schedule_conversations => schedule_conversations = true,
                _ => http_args.push(argument),
            }
        }
        let process_runner = RemotePythonRunner::from_environment().map(Arc::new);
        let process_admission = process_runner.clone();
        let deep = galaris_conversation::standalone_deep::Runtime::new(galaris_http::deployment_encryption());
        let deep_admission = deep.clone();
        let (voice_notices, voice_receiver) = tokio::sync::broadcast::channel(128);
        std::process::exit(galaris_http::serve_standalone_with_worker(
            http_args,
            move |reader, writer, settings| standalone_routes(
                reader, writer, settings, schedule_tasks, schedule_conversations, deep_admission, process_admission, voice_notices,
            ),
            |database| async move {
                if bootstrap { prepare_compiled_data(database).await } else { Ok(()) }
            },
            move |writer| start_standalone_workers(writer, schedule_tasks, schedule_conversations, deep, process_runner),
            Some(|connection, user, privileges, document| {
                Box::pin(galaris_document::live_events::project_update(
                    connection, user, privileges, document,
                ))
            }),
            Some(galaris_http::TaskEventProjections {
                visible: |connection, user, privileges, task| {
                    Box::pin(galaris_task::recent_read::detail(connection, user, privileges, task))
                },
                deleted: |connection, user, privileges, task| {
                    Box::pin(galaris_task::archival::deleted_projection(connection, user, privileges, task))
                },
                restored: |connection, user, privileges, task| {
                    Box::pin(galaris_task::archival::restored_projection(connection, user, privileges, task))
                },
                stopped: |connection, user, privileges, task| {
                    Box::pin(galaris_task::archival::stopped_projection(connection, user, privileges, task))
                },
            }),
            Some(|connection, user, privileges, goal| {
                Box::pin(goal_detail_http::project_update(connection, user, privileges, goal))
            }),
            Some(galaris_http::ChatEventProjections {
                room_access: |connection, user, privileges, room| Box::pin(
                    galaris_chat::standalone_live_events::room_scope(connection, user, privileges, room),
                ),
                round_message: |connection, room, round, message, published| Box::pin(
                    galaris_chat::standalone_live_events::round_message(connection, room, round, message, published),
                ),
                choice_message: Some(|connection, room, choice, message, is_answer| Box::pin(
                    galaris_messenger::standalone_choices::visible_choice_wakeup(connection, room, choice, message, is_answer),
                )),
                deep_commit: if schedule_conversations {
                    Some(|connection, room, submission, message, phase| Box::pin(
                        galaris_conversation::standalone_deep_events::linked(connection, room, submission, message, phase),
                    ))
                } else {
                    None
                },
            }),
            Some(galaris_http::ChatCallEvents {
                notices: voice_receiver,
                room_access: |connection, user, privileges, room| Box::pin(
                    galaris_chat::standalone_live_events::call_room_scope(connection, user, privileges, room),
                ),
            }),
        ));
    }
    if command.as_deref() == Some(std::ffi::OsStr::new("healthcheck")) {
        std::process::exit(galaris_http::healthcheck());
    }
    if command.as_deref() == Some(std::ffi::OsStr::new("postgres-listen")) {
        std::process::exit(galaris_database::notifications::run());
    }
    if command.as_deref() == Some(std::ffi::OsStr::new("dbadmin-advisory-lock")) {
        std::process::exit(galaris_dbadmin::sync_lock::run());
    }
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let command = command.as_deref().map(|value| value.to_str().unwrap_or(""));
    let infrastructure_result = if let Some(
        operation @ ("dbadmin-required-columns"
        | "dbadmin-unsupported-objects"
        | "dbadmin-schema-catalog"
        | "dbadmin-schema-plan"
        | "dbadmin-prepare-enums"
        | "dbadmin-clean-target"
        | "dbadmin-bootstrap-journal"
        | "dbadmin-materialize-target"
        | "dbadmin-atlas-sync"
        | "dbadmin-persist-result"
        | "dbadmin-merge-dataset"
        | "dbadmin-latest-summary"),
    ) = command
    {
        Some(galaris_dbadmin::postgres::run(
            operation,
            &mut input,
            &mut output,
        ))
    } else if command == Some("dbadmin-atlas") {
        Some(galaris_dbadmin::atlas::run(&mut input, &mut output))
    } else if command == Some("dbadmin-orchestrate") {
        Some(native_action_catalogue().and_then(|catalogue| {
            let data = native_data_catalogue()?;
            galaris_dbadmin::orchestration::run(&catalogue, &data, &mut input, &mut output)
        }))
    } else if command == Some("dbadmin-initialize-schema") {
        Some(galaris_dbadmin::fresh_schema::run(&mut input, &mut output))
    } else if command == Some("dbadmin-resume-compiled-actions") {
        Some(native_action_catalogue().and_then(|actions| {
            galaris_dbadmin::upgrade_resume::run(&actions, &mut input, &mut output)
        }))
    } else if command == Some("dbadmin-expand-prepared-upgrade") {
        use galaris_dbadmin::upgrade_expansion::{self, PreparedCatalogue};
        Some(upgrade_expansion::run_selected(|scope| {
            match scope {
                PreparedCatalogue::Hybrid => Ok((native_action_catalogue()?, native_data_catalogue()?)),
                PreparedCatalogue::Standalone => Ok((standalone_action_catalogue()?, standalone_data_catalogue()?)),
            }
        }, &mut input, &mut output))
    } else if command == Some("dbadmin-resume-native-upgrade") {
        Some(standalone_action_catalogue().and_then(|actions| {
            let data = standalone_data_catalogue()?;
            galaris_dbadmin::upgrade_expansion::run_resume(&actions, &data, &mut input, &mut output)
        }))
    } else if command == Some(dbadmin_operator::SUBCOMMAND) {
        Some(dbadmin_operator::run(&args.collect::<Vec<_>>(), &mut output))
    } else if command == Some("dbadmin-synchronize-native") {
        Some(standalone_action_catalogue().and_then(|actions| {
            let data = standalone_data_catalogue()?;
            let options: Vec<_> = args.collect();
            match options.as_slice() {
                [] => galaris_dbadmin::synchronize::run(&actions, &data, &mut input, &mut output),
                [option] if option == "--environment" =>
                    galaris_dbadmin::synchronize::run_from_environment(
                        &actions, &data, galaris_dbadmin::synchronize::OperationMode::from_environment(), &mut output,
                    ),
                _ => Err("usage: galaris-runtime dbadmin-synchronize-native [--environment]".into()),
            }
        }))
    } else if matches!(command, Some("dbadmin-upgrade-preflight" | "dbadmin-stage-compiled-upgrade" | "dbadmin-prepare-native-upgrade")) {
        use galaris_dbadmin::upgrade_preflight::Mode;
        let mode = match command {
            Some("dbadmin-stage-compiled-upgrade") => Mode::StageCompiledActions,
            Some("dbadmin-prepare-native-upgrade") => Mode::NativePreparation,
            _ => Mode::Preview,
        };
        Some(standalone_action_catalogue().and_then(|release_actions| {
            let release_data = standalone_data_catalogue()?;
            let release = (&release_actions, &release_data);
            let compatibility;
            let scheduled = match mode {
                Mode::NativePreparation => release,
                _ => {
                    compatibility = (native_action_catalogue()?, native_data_catalogue()?);
                    (&compatibility.0, &compatibility.1)
                }
            };
            galaris_dbadmin::upgrade_preflight::run(mode, scheduled, release, &mut input, &mut output)
        }))
    } else if command == Some("dbadmin-release-obligations") {
        Some(standalone_action_catalogue().and_then(|actions| {
            let data = standalone_data_catalogue()?;
            galaris_dbadmin::upgrade_preflight::describe_release_obligations(&actions, &data, &mut output)
        }))
    } else if command == Some("dbadmin-data-catalogue") {
        Some(native_data_catalogue().and_then(|catalogue| catalogue.describe(&mut output)))
    } else if command == Some("dbadmin-data-plan") {
        Some(native_data_catalogue().and_then(|catalogue| native_data::run_plan(&catalogue, &mut input, &mut output)))
    } else if command == Some("dbadmin-run-native-data") {
        Some(native_data_catalogue().and_then(|catalogue| native_data::run_command(&catalogue, &mut input, &mut output)))
    } else if command == Some("document-read-receipt") {
        Some(galaris_document::task_read_receipts::run(&mut input, &mut output))
    } else if command == Some("document-reconcile-effective-access") {
        Some(galaris_document::effective_sharing::run(&mut input, &mut output))
    } else if command == Some("process-python-step") {
        Some(galaris_process::remote_python_activity::run(&mut input, &mut output).map_err(|error| error.to_string()))
    } else if command == Some("documentation-index") {
        Some(galaris_documentation::run_index_command(&mut input, &mut output))
    } else if command == Some("document-reconcile-sharing-inheritance") {
        Some(galaris_document::sharing_inheritance::run(&mut input, &mut output))
    } else if command == Some("dbadmin-messenger-contact-replay") {
        Some(galaris_messenger::contact_memory_reconcile::run(&mut input, &mut output))
    } else if command == Some("process-retire-technical") {
        Some(galaris_process::technical_retirement::run(&mut input, &mut output))
    } else if command == Some("process-move-document-analyses") {
        Some(galaris_process::document_analysis_migration::run(&mut input, &mut output))
    } else if command == Some("process-legacy-definition-storage") {
        Some(galaris_process::legacy_definition_storage::run(&mut input, &mut output))
    } else if command == Some("process-attest-legacy-definition-source") {
        Some(galaris_process::legacy_definition_attestation::run(&mut input, &mut output))
    } else if command == Some("skill-transfer-personal-learning") {
        Some(galaris_skill::legacy_learning::run(&mut input, &mut output))
    } else if command == Some("skill-materialize-learning-package") {
        Some(galaris_skill::learning_transfer_files::run(&mut input, &mut output))
    } else if command == Some("file-share-reconcile-root-titles") {
        Some(galaris_file_share::catalogue_root_titles::run(&mut input, &mut output))
    } else if command == Some("dbadmin-task-editorial-plain") {
        Some(galaris_task::editorial_migration::run(&mut input, &mut output))
    } else if command == Some("dbadmin-agent-editorial-html") {
        Some(galaris_agent::editorial_migration::run(&mut input, &mut output))
    } else if command == Some("dbadmin-authorization-catalogue") {
        Some(galaris_authorize::dbadmin::catalogue(&mut output))
    } else if command == Some("dbadmin-action-catalogue") {
        Some(native_action_catalogue().and_then(|catalogue| catalogue.describe(&mut output)))
    } else if command == Some("dbadmin-run-native-action") {
        Some(native_action_catalogue().and_then(|catalogue| native_action::run_command(&catalogue, &mut input, &mut output)))
    } else if command == Some("dbadmin-action-journal") {
        Some(native_action_catalogue().and_then(|catalogue| native_action::run_journal(&catalogue, &mut input, &mut output)))
    } else if command == Some("authorize-role-privileges") {
        Some(galaris_authorize::role_privileges::run(&mut input, &mut output))
    } else if command == Some("authorize-delete-assignment") {
        Some(galaris_authorize::assignment_storage::run(&mut input, &mut output))
    } else if command == Some("user-authenticate") {
        Some(galaris_user::access::run(&mut input, &mut output))
    } else if command == Some("user-browser-sessions") {
        Some(galaris_user::refresh_storage::run(&mut input, &mut output))
    } else if command == Some("storage-publish-derivative") {
        Some(galaris_storage::derivatives::run(&mut input, &mut output))
    } else if command == Some("params-list") {
        Some(galaris_params::run(&mut input, &mut output))
    } else if command == Some("user-purge-sessions") {
        Some(galaris_user::retention::run(&mut input, &mut output))
    } else if command == Some("plugin-registry") {
        Some(galaris_plugin::registry::run(&mut input, &mut output))
    } else if command == Some("plugin-registry-read") {
        Some(galaris_plugin::registry_read::run(&mut input, &mut output))
    } else if command == Some("inference-journal") {
        Some(galaris_llm::inference_journal::run(&mut input, &mut output))
    } else if command == Some("inference-cursor") {
        Some(galaris_llm::inference_cursor::run(&mut input, &mut output))
    } else if command == Some("inference-lifecycle") {
        Some(galaris_llm::inference_lifecycle::run(
            &mut input,
            &mut output,
        ))
    } else if command == Some("conversation-checkpoint-write") {
        Some(galaris_conversation::checkpoint_storage::run(
            &mut input,
            &mut output,
        ))
    } else if command == Some("conversation-turn-admission") {
        Some(galaris_conversation::turn_admission::run(
            &mut input,
            &mut output,
        ))
    } else if command == Some("mail-inbound-receipts") {
        Some(galaris_mail::inbound_receipts::run(&mut input, &mut output))
    } else if command == Some("service-authorization-storage") {
        Some(galaris_services::authorization_storage::run(&mut input, &mut output))
    } else if command == Some("conversation-scheduler") {
        Some(galaris_conversation::scheduler_storage::run(
            &mut input,
            &mut output,
        ))
    } else if command == Some("task-run-write") {
        Some(galaris_task::run_storage::run(&mut input, &mut output))
    } else if command == Some("task-live-projection") {
        Some(galaris_task::live_storage::run(&mut input, &mut output))
    } else if command == Some("task-scheduler") {
        Some(galaris_task::scheduler_storage::run(&mut input, &mut output))
    } else if command == Some("task-plan-install") {
        Some(galaris_task::plan_storage::run(&mut input, &mut output))
    } else if command == Some("task-effect-evidence") {
        Some(galaris_services::task_effect_evidence::run(&mut input, &mut output))
    } else if command == Some("llm-call-admission") {
        Some(galaris_llm::call_admission::run::<galaris_task::TaskAuthorization, galaris_conversation::ConversationAuthorization>(&mut input, &mut output))
    } else if command == Some("llm-call-lifecycle") {
        Some(galaris_llm::call_lifecycle::run::<FailureWriter>(
            &mut input,
            &mut output,
        ))
    } else if command == Some("incident-capture") {
        Some(galaris_incident::run(&mut input, &mut output))
    } else {
        None
    };
    if let Some(result) = infrastructure_result {
        if let Err(error) = result {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    let result = match command {
        Some("checkpoint-policy") => galaris_harness::checkpoint_policy::run(&mut input, &mut output),
        Some("skill-guide") => galaris_harness::run_skill_guide(&mut input, &mut output),
        Some("conversation-checkpoint-read") => galaris_conversation::checkpoint_codec::run(&mut input, &mut output),
        Some("http-transfer") => http_transport::run(&mut input, &mut output),
        Some("service-catalog-yaml") => {
            galaris_services::catalog_yaml::run(&mut input, &mut output)
        }
        Some("mcp-discover") => mcp_streamable::discover_tools(&mut input, &mut output),
        Some("mcp-call") => mcp_streamable::invoke_tool(&mut input, &mut output),
        Some("mcp-stdio-discover") => mcp_stdio::discover_tools(&mut input, &mut output),
        Some("mcp-stdio-call") => mcp_stdio::invoke_tool(&mut input, &mut output),
        Some("plugin-verify-archive") => galaris_plugin::verify_archive(&mut input, &mut output),
        Some("plugin-verify-index") => galaris_plugin::verify_index(&mut input, &mut output),
        Some("plugin-remote-catalogue") => {
            galaris_plugin::remote_catalog::run(&mut input, &mut output)
        }
        Some("plugin-stage-catalogue") => galaris_plugin::publication::run(&mut input, &mut output),
        Some("plugin-preview-wasm") => galaris_plugin::wasm_preview::run(&mut input, &mut output),
        Some("provider-profile") => galaris_llm::provider_profile::run(&mut input, &mut output),
        Some("file-provider") => galaris_file_share::http_files::run(&mut input, &mut output),
        Some("document-codec") => galaris_document::codecs::run(&mut input, &mut output),
        Some("plugin-document-wasm") => galaris_plugin::wasm_document::run(&mut input, &mut output),
        Some("--version") => {
            use std::io::Write;
            writeln!(output, "galaris-runtime protocol 86").map_err(|_| "could not return version")
        }
        Some("dbadmin-transitions") => galaris_dbadmin::run(&mut input, &mut output),
        Some("authorize-administrator") => galaris_authorize::run(&mut input, &mut output),
        Some("authorize-assignments") => galaris_authorize::assignments(&mut input, &mut output),
        Some("user-failed-login") => galaris_user::run(&mut input, &mut output),
        Some("user-refresh-rotation") => galaris_user::refresh::run(&mut input, &mut output),
        Some("user-mfa") => galaris_user::mfa::run(&mut input, &mut output),
        Some("chat") => galaris_llm::chat_completion(&mut input, &mut output, StreamMode::Text),
        Some("protocol") => {
            galaris_llm::chat_completion(&mut input, &mut output, StreamMode::Protocol)
        }
        Some("responses-http") => {
            galaris_llm::chat_completion(&mut input, &mut output, StreamMode::Responses)
        }
        Some("responses-journal") => galaris_llm::responses::run_journal(&mut input, &mut output),
        Some("responses-gateway-journal") => {
            galaris_llm::responses::run_wire_journal(&mut input, &mut output, true)
        }
        Some("responses-structured-journal") => {
            galaris_llm::responses::run_structured_journal(&mut input, &mut output)
        }
        Some("completion-journal") => galaris_llm::completion_journal::run(&mut input, &mut output),
        Some("text-wire") => galaris_llm::text_wire::run(&mut input, &mut output),
        Some("openai-wire-profile") => galaris_llm::openai_profile::run(&mut input, &mut output),
        Some("provider-wire-profile") => {
            galaris_llm::provider_wire_profile::run(&mut input, &mut output)
        }
        Some("chat-journal") => {
            galaris_llm::chat_journal::run_journal(&mut input, &mut output, false)
        }
        Some("chat-gateway-journal") => {
            galaris_llm::chat_journal::run_journal(&mut input, &mut output, true)
        }
        Some("chat-text-journal") => {
            galaris_llm::chat_journal::run_text_journal(&mut input, &mut output)
        }
        Some("read-turn") => galaris_harness::task::run(&mut input, &mut output),
        Some("task-loop") => galaris_harness::task_loop::run(&mut input, &mut output),
        Some("task-effects") => galaris_harness::task_loop::run_effects(&mut input, &mut output),
        Some("conversation-read") => galaris_harness::conversation::run(&mut input, &mut output),
        Some("dispatch") => galaris_agent::dispatch::run(&mut input, &mut output),
        Some("structured-output") => galaris_llm::structured::run_generic(&mut input, &mut output),
        Some("recording-tool-loop") => galaris_llm::recording_tools::run(&mut input, &mut output),
        Some("planner") => galaris_agent::planner::run(&mut input, &mut output),
        Some("planner-advance") => galaris_agent::planner_state::run(&mut input, &mut output),
        Some("process-convergence") => galaris_process::bpmn_convergence::run(&mut input, &mut output),
        Some("task-objective") => {
            galaris_conversation::task_objective::run(&mut input, &mut output)
        }
        None => {
            galaris_harness::confirm(&mut input, &mut output).map_err(|_| "invalid text result")
        }
        Some(_) => Err("unknown runtime command"),
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
