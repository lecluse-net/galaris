use crate::modules::Module;

mod archives;
mod authorization;
mod metadata;
mod migration;
mod models;
mod ownership;
mod personal;
mod privileges;
mod router;
pub(crate) mod runtime;
mod seed;
mod service;
mod storage;

pub(crate) use router::routes;
pub(crate) use service::{
    deactivate_owned_assignments, has_configured_skills, initialize_agent_assignments,
    initialize_galaris_agent_skills, lock_agent_assignment_catalogue,
};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&migration::RENAME_TOOL],
    dataset: Some(|context| Box::pin(seed::synchronize(context.connection))),
    ..Module::new("app.skill")
};
