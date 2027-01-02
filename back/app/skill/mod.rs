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
use galaris_app_skill::paths;
#[cfg(any(test, galaris_coverage))]
pub(crate) use galaris_app_skill::has_configured_skills;
mod storage;

pub(crate) use router::{routes, service_skill_target, skill_code};
#[cfg(test)]
pub(crate) use service::{deactivate_owned_assignments, initialize_agent_assignments};
pub(crate) use service::{
    initialize_galaris_agent_skills, lock_agent_assignment_catalogue,
};

/// Agent and Skill share a transaction for the lifetime of each change.
pub(crate) fn subscribe_to_agents() {
    use crate::app::agent::lifecycle::{ARCHIVED, BEFORE_WRITE, CHANGES, CREATED, CREATIONS, PREPARATIONS, UPDATED};

    static SUBSCRIBED: std::sync::Once = std::sync::Once::new();
    SUBSCRIBED.call_once(|| {
        let _ = PREPARATIONS.on(BEFORE_WRITE, |event| {
            event.apply(|db, ()| Box::pin(service::lock_agent_assignment_catalogue(db)));
        });
        let _ = CREATIONS.on(CREATED, |event| {
            event.apply(|tx, created, _| Box::pin(async move {
                service::initialize_agent_assignments(tx, created.id).await?;
                Ok(())
            }));
        });
        let _ = CHANGES.on(UPDATED, |event| {
            event.apply(|db, id| Box::pin(service::initialize_agent_assignments(db, id)));
        });
        let _ = CHANGES.on(ARCHIVED, |event| {
            event.apply(|db, id| Box::pin(service::deactivate_owned_assignments(db, id)));
        });
    });
}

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

pub(crate) mod tools;
pub(crate) const TOOL_INVENTORY: &str = include_str!("tools.json");

pub(crate) mod access;

#[cfg(test)]
pub(crate) mod execution_port;

#[cfg(test)]
#[path = "tests/mcp_port.rs"]
pub(crate) mod mcp_port;
