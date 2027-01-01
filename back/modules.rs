use crate::{
    app, bridge,
    core::{self, authorize, dbadmin, params, user},
};
use dbadmin::{
    model::{Enum, Model, Object, TableRowSecurity},
    module_actions::{ModuleAction, ModuleReconciler},
    schema_projection::SchemaProjection,
};

// Bind application services once, outside the physical call implementation.
pub(crate) use app::orchestration::{prompts::Prompts, turns::Turns};

type Dataset = dbadmin::Dataset<database::Input>;
pub(crate) type ModuleDataset = dbadmin::ModuleDataset<database::Input>;

pub struct Module {
    pub name: &'static str,
    pub models: &'static [&'static Model],
    pub enums: &'static [&'static Enum],
    pub objects: &'static [&'static Object],
    pub row_security: &'static [TableRowSecurity],
    pub privileges: &'static [&'static str],
    pub dataset: Option<Dataset>,
    pub datasets: &'static [ModuleDataset],
    pub actions: &'static [&'static ModuleAction],
    pub schema_projections: &'static [(&'static str, SchemaProjection)],
    pub reconcilers: &'static [&'static ModuleReconciler],
}

impl Module {
    pub(crate) const fn new(name: &'static str) -> Self {
        Self {
            name,
            models: &[],
            enums: &[],
            objects: &[],
            row_security: &[],
            privileges: &[],
            dataset: None,
            datasets: &[],
            actions: &[],
            schema_projections: &[],
            reconcilers: &[],
        }
    }
}

/// The Console owns signed releases. Bind their payload and lease coordination here.
pub(crate) const CONSOLE_PAYLOAD: &dyn app::console::ReleasePayload = &app::code_server::Payload;
pub(crate) const CONSOLE_SESSIONS: &dyn app::console::ReleaseSessions = &app::code::EditorSessions;

pub(crate) fn configured_tools(
    code: &str, calendar: bool, mail: bool,
) -> impl Iterator<Item = &'static app::tools::Tool> {
    app::services::native_capabilities::for_configuration(code, calendar)
        .chain(app::messenger::mail_tools::configuration(mail))
}

pub(crate) static TOOL_SOURCES: app::tools::Sources = app::tools::Sources {
    settings: |db, agent| Box::pin(app::connection::capabilities::agent_tool_settings(db, agent)),
    declarations: |code| app::services::native_capabilities::for_configuration(code, false).collect(),
    active_shared_codes: |db, agent, documentation| {
        Box::pin(app::skill::runtime::active_shared_codes(db, agent, documentation))
    },
    skills: |db, agent| Box::pin(app::skill::runtime::catalogue(db, agent, true, None)),
};

pub(crate) const TOOL_INVENTORIES: &[&str] = &[
    app::agent::TOOL_INVENTORY,
    app::browser::TOOL_INVENTORY,
    app::calendar::TOOL_INVENTORY,
    app::chat::TOOL_INVENTORY,
    app::connection::TOOL_INVENTORY,
    app::console::TOOL_INVENTORY,
    app::contact::TOOL_INVENTORY,
    app::document::TOOL_INVENTORY,
    app::documentation::TOOL_INVENTORY,
    app::file_share::TOOL_INVENTORY,
    app::goal::TOOL_INVENTORY,
    app::image::TOOL_INVENTORY,
    app::incident::TOOL_INVENTORY,
    app::inference::TOOL_INVENTORY,
    app::lab::TOOL_INVENTORY,
    app::memory::TOOL_INVENTORY,
    app::messenger::TOOL_INVENTORY,
    app::multimedia::TOOL_INVENTORY,
    app::process::TOOL_INVENTORY,
    app::project::TOOL_INVENTORY,
    app::rest::TOOL_INVENTORY,
    app::skill::TOOL_INVENTORY,
    app::topic::TOOL_INVENTORY,
    app::work::TOOL_INVENTORY,
];

/// Bind model management adapters at composition time.
pub(crate) const MANAGED_LLM_PROVIDERS: &[&app::llm::provider_catalog::ManagedProvider] =
    &[&bridge::ollama::PROVIDER];

pub(crate) use bridge::anthropic::messages;
pub(crate) use bridge::openai::llm::{specialist as compatible_specialist, subscription_wire};
pub(crate) const SUBSCRIPTION: &app::llm::provider_catalog::ProviderProfile = &bridge::openai::CHATGPT_PROFILE;
pub(crate) use bridge::openrouter::llm_defaults::{DEFAULT_MODELS, SELECTIONS};
pub(crate) const LEGACY_DECISION_PROVIDER: &str = bridge::openrouter::PROVIDER_PROFILE.code;
pub(crate) const INITIAL_PROVIDER: &app::llm::provider_catalog::ProviderProfile = &bridge::openrouter::PROVIDER_PROFILE;
pub(crate) const COMPATIBLE_SPEECH: &dyn app::inference::speech_transport::SpeechWire = &bridge::openai::llm_audio::Playback;
pub(crate) const COMPATIBLE_TRANSCRIPTION: &dyn app::inference::audio_transport::TranscriptionWire = &bridge::openai::llm_audio::Transcribe;

pub(crate) const MANAGED_LLM_TRANSPORTS: &[&app::inference::adapters::ManagedTransport] =
    &[&bridge::ollama::TRANSPORT];

pub(crate) const CONNECTION_PROBE: app::llm::provider_router::ConnectionProbe =
    app::llm::provider_router::ConnectionProbe(|base, key, model| {
        Box::pin(app::inference::probe::test_decision(base, key, model))
    });

// One registration per provider, two independent contracts.
macro_rules! llm_providers {
    ($($vendor:ident => $profile:ident : $adapter:ident),+ $(,)?) => {
        pub(crate) const LLM_PROFILES: &[&app::llm::provider_catalog::ProviderProfile] =
            &[$(&bridge::$vendor::$profile),+];
        pub(crate) const LLM_ADAPTERS: &[(&str, &app::inference::adapters::Adapter)] =
            &[$((bridge::$vendor::$profile.code, &bridge::$vendor::llm::$adapter)),+];
    };
}

llm_providers! {
    openrouter => PROVIDER_PROFILE: PROVIDER,
    mammouth => PROVIDER_PROFILE: PROVIDER,
    openai => API_PROFILE: API,
    openai => CHATGPT_PROFILE: CHATGPT,
    anthropic => PROVIDER_PROFILE: PROVIDER,
    deepseek => PROVIDER_PROFILE: PROVIDER,
    fireworks => PROVIDER_PROFILE: PROVIDER,
    groq => PROVIDER_PROFILE: PROVIDER,
    mistral => PROVIDER_PROFILE: PROVIDER,
    together => PROVIDER_PROFILE: PROVIDER,
    cerebras => PROVIDER_PROFILE: PROVIDER,
    google => GEMINI_PROFILE: GEMINI,
    google => TTS_PROFILE: TTS,
    xai => PROVIDER_PROFILE: PROVIDER,
    nvidia => PROVIDER_PROFILE: PROVIDER,
    huggingface => PROVIDER_PROFILE: PROVIDER,
    cohere => PROVIDER_PROFILE: PROVIDER,
    perplexity => PROVIDER_PROFILE: PROVIDER,
    elevenlabs => PROVIDER_PROFILE: PROVIDER,
    sunoapi => PROVIDER_PROFILE: PROVIDER,
    azure_speech => PROVIDER_PROFILE: PROVIDER,
}

pub(crate) static SPEECH_PROFILES: std::sync::LazyLock<Vec<&str>> =
    std::sync::LazyLock::new(|| {
        LLM_PROFILES
            .iter()
            .filter(|p| {
                let adapter = app::inference::adapters::by_code(Some(p.code));
                adapter.speech.is_some() || adapter.pcm_only
            })
            .map(|p| p.code)
            .collect()
    });

/// Galaris supplies the schema, dataset inputs and transaction observers.
pub(crate) mod database {
    use super::{ACTIVE, Module, dbadmin, params};
    use crate::core::{crypto::Encryption, settings::Settings, store};
    use dbadmin::{DbAdmin, DbAdminError, Preparation, Reference, ResultSummary};
    use sqlx::{Connection, PgConnection, PgPool};
    use std::{collections::BTreeSet, sync::OnceLock};

    pub struct Input {
        pub(super) encryption: Encryption,
        pub(super) privileges: BTreeSet<&'static str>,
    }

    pub(crate) const WRITES: dbadmin::Writes = dbadmin::Writes {
        before_commit: Some(|db| Box::pin(async move {
            store::stage(db, &[]).await?;
            Ok(())
        })),
        after_commit: Some(|pool| store::invalidate(pool, &[])),
    };

    pub(crate) struct Catalogue {
        pub engine: DbAdmin<Input>,
        privileges: BTreeSet<&'static str>,
    }

    #[cfg(test)]
    impl std::ops::Deref for Catalogue {
        type Target = DbAdmin<Input>;
        fn deref(&self) -> &Self::Target { &self.engine }
    }

    #[cfg(test)]
    pub(crate) fn catalogue(modules: impl IntoIterator<Item = &'static Module>) -> Result<Catalogue, DbAdminError> {
        build(modules, false)
    }

    fn build(modules: impl IntoIterator<Item = &'static Module>, full: bool) -> Result<Catalogue, DbAdminError> {
        let mut privileges = BTreeSet::new();
        let mut definitions = Vec::new();
        for module in modules {
            for &code in module.privileges {
                if !privileges.insert(code) {
                    tracing::error!(module = module.name, code, "Duplicate privilege in DbAdmin catalogue");
                    return Err(DbAdminError::Message("Duplicate privilege in DbAdmin catalogue"));
                }
            }
            definitions.push(dbadmin::Definition {
                name: module.name,
                tables: module.models,
                enums: module.enums,
                objects: module.objects,
                row_security: module.row_security,
                dataset: module.dataset,
                datasets: module.datasets,
                actions: module.actions,
                schema_projections: module.schema_projections,
                reconcilers: module.reconcilers,
            });
        }
        let mut config = dbadmin::Config::<Input> {
            extensions: &["vector", "pg_trgm"],
            reference: Some(reference),
            writes: WRITES,
            ..Default::default()
        };
        if full {
            config.prepare = Some(|db, apply| Box::pin(cleanup(db, apply)));
            config.after_convergence = Some(|ctx| Box::pin(async move {
                crate::signing_key::verify_signing_key(ctx.connection, &ctx.input.encryption).await?;
                params::web_push::prepare_startup(ctx.connection, &ctx.input.encryption)
                    .await
                    .map_err(|error| DbAdminError::Plan(format!("Web Push startup: {error}")))
            }));
        }
        Ok(Catalogue { engine: DbAdmin::new(config, definitions)?, privileges })
    }

    pub(crate) fn active() -> Result<Catalogue, DbAdminError> {
        build(ACTIVE, true)
    }

    pub(crate) async fn synchronize(pool: &PgPool, settings: &Settings, mode: &'static str, dry_run: bool) -> Result<ResultSummary, DbAdminError> {
        synchronize_catalogue(pool, settings, mode, dry_run, &active()?).await
    }

    #[cfg(test)]
    pub(crate) async fn synchronize_modules(
        pool: &PgPool, settings: &Settings, mode: &'static str, dry_run: bool,
        modules: impl IntoIterator<Item = &'static Module>,
    ) -> Result<ResultSummary, DbAdminError> {
        synchronize_catalogue(pool, settings, mode, dry_run, &catalogue(modules)?).await
    }

    pub(crate) async fn synchronize_catalogue(
        pool: &PgPool, settings: &Settings, mode: &'static str, dry_run: bool, catalogue: &Catalogue,
    ) -> Result<ResultSummary, DbAdminError> {
        let input = if dry_run { None } else {
            Some(Input {
                encryption: Encryption::from_master_key(settings.encryption_master_key.as_deref(), settings.is_dev())
                    .map_err(DbAdminError::Message)?,
                privileges: catalogue.privileges.clone(),
            })
        };
        catalogue.engine.synchronize(pool, input.as_ref(), mode, settings.dbadmin_timeout, &settings.database.password).await
    }

    async fn cleanup(connection: &mut PgConnection, apply: bool) -> Result<Preparation, DbAdminError> {
        let mut changes = Preparation::default();
        // Only a full synchronization owns the legacy infrastructure.
        // List the archive tables together so internal foreign keys are fine.
        // RESTRICT prevents cascading into unrelated user objects.
        let obsolete: Vec<String> = sqlx::query_scalar(
            "SELECT format('%I.%I', n.nspname, c.relname)
             FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
             WHERE c.relkind IN ('r','p','f') AND (n.nspname='galaris_migration'
                OR (n.nspname='public' AND c.relname IN
                    ('dbadmin_runs','dbadmin_issues','dbadmin_actions','dbadmin_action_revisions')))
             ORDER BY 1",
        ).fetch_all(&mut *connection).await?;
        let archive: bool = sqlx::query_scalar("SELECT to_regnamespace('galaris_migration') IS NOT NULL")
            .fetch_one(&mut *connection).await?;
        changes.changed |= archive || !obsolete.is_empty();
        if apply && changes.changed {
            let mut cleanup = connection.begin().await?;
            let dropped: Result<(), sqlx::Error> = async {
                if !obsolete.is_empty() {
                    sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {} RESTRICT", obsolete.join(", "))))
                        .execute(&mut *cleanup).await?;
                }
                if archive {
                    sqlx::query("DROP SCHEMA galaris_migration RESTRICT").execute(&mut *cleanup).await?;
                }
                Ok(())
            }.await;
            if let Err(error) = dropped {
                cleanup.rollback().await?;
                changes.changed = false;
                changes.warning = Some(format!("Legacy cleanup deferred: {}", DbAdminError::from(error)));
            } else {
                cleanup.commit().await?;
            }
        }
        Ok(changes)
    }

    pub(crate) const PATH: &str = "/opt/galaris-dbadmin.json";
    pub(crate) const CHECKSUM: &str = "/opt/galaris-dbadmin.sha256";

    pub(crate) fn reference() -> Result<&'static Reference, DbAdminError> {
        static DATA: OnceLock<Reference> = OnceLock::new();
        if let Some(data) = DATA.get() {
            return Ok(data);
        }
        let bytes = std::fs::read(PATH).map_err(|error| {
            DbAdminError::Plan(format!("Cannot read DbAdmin reference {PATH}: {error}"))
        })?;
        let checksum = std::fs::read_to_string(CHECKSUM).map_err(|error| {
            DbAdminError::Plan(format!("Cannot read DbAdmin checksum {CHECKSUM}: {error}"))
        })?;
        let data = Reference::decode(&bytes, checksum.trim())?;
        Ok(DATA.get_or_init(|| data))
    }

    pub(crate) async fn build_reference() -> Result<(), Box<dyn std::error::Error>> {
        let options = sqlx::postgres::PgConnectOptions::new()
            .socket("/build-dbadmin").username("postgres").database("postgres");
        let mut db = PgConnection::connect_with(&options).await?;
        let reference = active()?.engine.compile_reference(&mut db).await?;
        println!("{}", serde_json::to_string(&reference)?);
        Ok(())
    }
}

pub(crate) const BRIDGE_PRESETS: &[&str] = &[
    #[cfg(room_polling)]
    bridge::room_polling::SERVICE,
];

pub const ACTIVE: &[Module] = &[
    Module {
        name: "core.dbadmin",
        enums: &[],
        models: &[],
        privileges: &[],
        dataset: None,
        ..Module::new("core.dbadmin")
    },
    Module {
        name: "core.params",
        enums: &[],
        models: &[&params::models::PARAM],
        privileges: params::privileges::DEFINITIONS,
        dataset: Some(|context| {
            Box::pin(crate::signing_key::seed_defaults(
                context.connection,
                &context.input.encryption,
            ))
        }),
        ..Module::new("core.params")
    },
    Module {
        name: "core.user",
        enums: &[],
        models: &[
            &user::models::USER,
            &user::models::USER_HELP_DISMISSAL,
            &user::models::USER_TOKEN,
            &user::models::REFRESH_SESSION,
            &user::models::AGENT_GROUPS,
            &user::models::TEAM_AUDIT,
            &user::models::TEAM_USERS,
        ],
        privileges: user::privileges::DEFINITIONS,
        dataset: None,
        ..Module::new("core.user")
    },
    Module {
        name: "core.authorize",
        enums: &[],
        models: &[
            &authorize::models::PRIVILEGE_LIST,
            &authorize::models::PRIVILEGE_LIST_DEFAULT,
            &authorize::models::PRIVILEGE,
            &authorize::models::ROLE,
            &authorize::models::ROLE_PRIVILEGE,
            &authorize::models::ASSIGNMENT,
        ],
        privileges: authorize::privileges::DEFINITIONS,
        actions: &[
            &authorize::migration::DOMAIN_PROJECTION,
            &authorize::migration::FUNCTIONAL_ISOLATION,
        ],
        dataset: Some(|context| {
            Box::pin(authorize::seed_privileges(
                context.connection,
                &context.input.privileges,
            ))
        }),
        ..Module::new("core.authorize")
    },
    Module {
        name: "core.storage",
        models: core::storage::MODELS,
        reconcilers: core::storage::RECONCILERS,
        ..Module::new("core.storage")
    },
    Module {
        name: "app.incident",
        models: app::incident::MODELS,
        privileges: app::incident::PRIVILEGES,
        ..Module::new("app.incident")
    },
    app::services::MODULE,
    Module {
        name: "app.plugin",
        models: app::plugin::MODELS,
        privileges: app::plugin::PRIVILEGES,
        ..Module::new("app.plugin")
    },
    Module {
        name: "app.documentation",
        models: app::documentation::MODELS,
        ..Module::new("app.documentation")
    },
    Module {
        name: "app.agent",
        reconcilers: &[&crate::installation_assistant::RECONCILER],
        models: app::agent::MODELS,
        privileges: app::agent::PRIVILEGES,
        actions: app::agent::ACTIONS,
        ..Module::new("app.agent")
    },
    Module {
        name: "app.share",
        models: app::share::MODELS,
        objects: app::share::OBJECTS,
        reconcilers: app::share::RECONCILERS,
        ..Module::new("app.share")
    },
    app::orchestration::MODULE,
    app::inference::MODULE,
    app::harnesses::MODULE,
    app::connection::MODULE,
    app::calendar::MODULE,
    app::skill::MODULE,
    app::llm::MODULE,
    app::topic::MODULE,
    app::document::MODULE,
    app::memory::MODULE,
    app::contact::MODULE,
    app::dream::MODULE,
    app::work::MODULE,
    app::goal::MODULE,
    app::project::MODULE,
    Module {
        name: "app.dashboard",
        privileges: app::dashboard::PRIVILEGES,
        ..Module::new("app.dashboard")
    },
    app::lab::MODULE,
    app::messenger::MODULE,
    app::chat::MODULE,
    app::conversation::MODULE,
    app::browser::MODULE,
    app::image::MODULE,
    Module {
        name: "app.audio",
        privileges: app::audio::PRIVILEGES,
        ..Module::new("app.audio")
    },
    app::onboarding::MODULE,
    app::voice::MODULE,
    app::file_share::MODULE,
    app::dataset::MODULE,
    app::console::MODULE,
    app::code::MODULE,
    app::code_server::MODULE,
    Module {
        name: "app.process",
        models: app::process::MODELS,
        privileges: app::process::PRIVILEGES,
        actions: &[&app::process::TRANSFER],
        ..Module::new("app.process")
    },
    Module::new("app.process_runner"),
    app::multimedia::MODULE,
    app::mcp::MODULE,
    Module::new(bridge::n8n::MODULE_NAME),
    bridge::vscode::MODULE,
    bridge::mail::MODULE,
    bridge::calendar::MODULE,
    bridge::one_bot::MODULE,
    bridge::matrix::MODULE,
    #[cfg(room_polling)]
    Module::new(bridge::room_polling::MODULE_NAME),
    Module::new(bridge::samba::MODULE_NAME),
    bridge::telegram::MODULE,
    bridge::whatsapp::MODULE,
    bridge::openrouter::MODULE,
    bridge::systemone::MODULE,
    bridge::mammouth::MODULE,
    bridge::openai::MODULE,
    bridge::anthropic::MODULE,
    bridge::deepseek::MODULE,
    bridge::fireworks::MODULE,
    bridge::groq::MODULE,
    bridge::mistral::MODULE,
    bridge::models_dev::MODULE,
    bridge::together::MODULE,
    bridge::cerebras::MODULE,
    bridge::google::MODULE,
    bridge::xai::MODULE,
    bridge::nvidia::MODULE,
    bridge::huggingface::MODULE,
    bridge::cohere::MODULE,
    bridge::perplexity::MODULE,
    bridge::elevenlabs::MODULE,
    bridge::sunoapi::MODULE,
    bridge::azure_speech::MODULE,
    bridge::ollama::MODULE,
    bridge::rig::MODULE,
    bridge::claude_agent::MODULE,
];

/// Identifiers published by installed adapters. Consumer modules use these
/// lists to bind the same capabilities in SQL and in their public catalogues.
pub(crate) const SHARED_FILES: &[&str] = &[
    #[cfg(webdav)]
    env!("WEB_DAV_PROTOCOL"),
    "samba",
];
pub(crate) const FILE_PROTOCOLS: &[&str] = &[
    "affine",
    #[cfg(webdav)]
    env!("WEB_DAV_PROTOCOL"),
    "samba",
];
pub(crate) const MESSAGING: &[&str] = &[
    "internal", "matrix",
    #[cfg(room_polling)]
    env!("ROOM_PROTOCOL"),
    "one_bot", "telegram", "whatsapp",
];
pub(crate) const ROOM_PROTOCOL: Option<&str> = option_env!("ROOM_PROTOCOL");
pub(crate) use bridge::ROOM_ALIASES;

#[cfg(all(test, room_polling))]
pub(crate) use app::chat::incoming::transport as test_media;

#[cfg(test)]
pub(crate) const CONTACT_CASES: &[&str] = &[
    #[cfg(room_polling)]
    bridge::room_polling::CONTACT_CASE,
];
