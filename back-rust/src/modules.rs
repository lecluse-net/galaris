use crate::{
    app, bridge,
    core::{self, authorize, dbadmin, params, user},
};
use dbadmin::{
    Dataset, ModuleDataset,
    model::{Enum, Model, Object, TableRowSecurity},
    module_actions::{ModuleAction, ModuleReconciler},
    schema_projection::SchemaProjection,
};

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

pub(crate) fn python_coexist() -> impl Iterator<Item = &'static Module> {
    ACTIVE.iter().map(|module| match module.name {
        "app.llm" => &app::llm::PYTHON_COEXIST_MODULE,
        "app.services" => &app::services::PYTHON_COEXIST_MODULE,
        "app.chat" => &app::chat::PYTHON_COEXIST_MODULE,
        _ => module,
    })
}

pub const ACTIVE: &[Module] = &[
    Module {
        name: "core.dbadmin",
        enums: &[],
        models: dbadmin::models::JOURNAL,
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
            Box::pin(params::seed_defaults(
                context.connection,
                context.encryption,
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
                context.privileges,
            ))
        }),
        ..Module::new("core.authorize")
    },
    core::team::MODULE,
    core::storage::MODULE,
    app::incident::MODULE,
    app::services::MODULE,
    app::plugin::MODULE,
    app::documentation::MODULE,
    Module {
        reconcilers: &[&crate::installation_assistant::RECONCILER],
        ..app::agent::MODULE
    },
    app::share::MODULE,
    app::harness::MODULE,
    app::harnesses::MODULE,
    app::connection::MODULE,
    app::calendar::MODULE,
    app::skill::MODULE,
    app::webhook::MODULE,
    app::llm::MODULE,
    app::topic::MODULE,
    app::document::MODULE,
    app::memory::MODULE,
    app::contact::MODULE,
    app::dream::MODULE,
    app::work::MODULE,
    app::goal::MODULE,
    app::dashboard::MODULE,
    app::lab::MODULE,
    app::messenger::MODULE,
    app::chat::MODULE,
    app::conversation::MODULE,
    app::browser::MODULE,
    app::image::MODULE,
    app::audio::MODULE,
    app::onboarding::MODULE,
    app::voice::MODULE,
    app::file_share::MODULE,
    app::dataset::MODULE,
    app::console::MODULE,
    app::code::MODULE,
    app::process::MODULE,
    app::multimedia::MODULE,
    app::mcp::MODULE,
    bridge::harness::MODULE,
    bridge::claude_agent::MODULE,
    bridge::codex::MODULE,
    bridge::deepseek_harness::MODULE,
    bridge::n8n::MODULE,
    bridge::code_server::MODULE,
    bridge::mail::MODULE,
    bridge::calendar::MODULE,
    bridge::hermes::MODULE,
    bridge::one_bot::MODULE,
    bridge::matrix::MODULE,
    bridge::nextcloud::MODULE,
    bridge::samba::MODULE,
    bridge::telegram::MODULE,
    bridge::whatsapp::MODULE,
    bridge::openrouter::MODULE,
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
    bridge::byteplus::MODULE,
    bridge::azure_speech::MODULE,
    bridge::ollama::MODULE,
];
