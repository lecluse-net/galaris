use crate::modules::Module;

mod archives;
pub(crate) mod files;
pub(crate) mod learning;
mod authorization;
pub(crate) mod change;
pub(crate) mod mcp;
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

pub(crate) use router::{coexist_routes, routes, service_skill_target};
pub(crate) use service::{
    deactivate_owned_assignments, has_configured_skills, initialize_agent_assignments,
    initialize_galaris_agent_skills, lock_agent_assignment_catalogue,
    try_lock_agent_assignment_catalogue,
};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&migration::RENAME_TOOL],
    dataset: Some(|context| Box::pin(seed::synchronize(context.connection))),
    ..Module::new("app.skill")
};

/// Keep synthetic tool-free agents independent of the installed guide bundle.
#[cfg(test)]
pub(crate) async fn disable_shared_for_test<'e>(
    db: impl sqlx::PgExecutor<'e>,
    agent: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.agent_skills(agent_id,skill_id,active)
        SELECT $1,id,false FROM public.skills WHERE owner_agent_id IS NULL AND deleted_at IS NULL
        ON CONFLICT(agent_id,skill_id) DO UPDATE SET active=false",
    )
    .bind(agent)
    .execute(db)
    .await?;
    Ok(())
}
