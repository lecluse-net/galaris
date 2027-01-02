use sqlx::PgConnection;

use crate::{
    app::{
        agent::setup_status::has_configured_agents,
        process::setup_status::has_configured_processes,
        services::setup_status::has_configured_services, skill::has_configured_skills,
    },
    core::{authorize, params, user::Actor},
};

pub(super) use super::status::{Overview, Status};

type ResultFuture<'a> = futures_util::future::BoxFuture<'a, Result<bool, sqlx::Error>>;

#[derive(Clone, Copy)]
pub struct Queries {
    pub chat: fn(&mut PgConnection) -> ResultFuture<'_>,
    pub messaging: fn(&mut PgConnection, Option<i32>) -> ResultFuture<'_>,
}

pub(super) async fn load(db: &mut PgConnection, actor: &Actor, queries: Queries) -> Result<Overview, sqlx::Error> {
    let grants = authorize::granted_codes_in(
        &mut *db,
        actor,
        &[
            "AGENT_MANAGE_ALL", "AGENT_EDIT", "LLM_PROVIDER_EDIT", "SERVICE_ACCESS",
            "CONNECTION_EDIT", "SKILL_ACCESS", "SKILL_EDIT", "SKILL_ASSIGN",
            "PROCESS_READ", "PROCESS_LAUNCH", "PROCESS_ADMIN",
        ],
    )
    .await?;
    let owner = (!grants.contains("AGENT_MANAGE_ALL")).then_some(actor.user.id);
    let skills_access = ["SKILL_ACCESS", "SKILL_EDIT", "SKILL_ASSIGN"]
        .iter().any(|code| grants.contains(*code));
    let processes_access = ["PROCESS_READ", "PROCESS_LAUNCH", "PROCESS_ADMIN"]
        .iter().any(|code| grants.contains(*code));

    // Data state is independent of permission to act on an unfinished step.
    // Agent-backed scopes are ownership scopes, not dialogue/team membership.
    Ok(Overview {
        language_configured: params::stored_value_in(&mut *db, "DEFAULT_LANGUAGE")
            .await?
            .is_some_and(|language| !language.is_empty()),
        llm_provider: Status::new(grants.contains("LLM_PROVIDER_EDIT"), (queries.chat)(db).await?),
        tools: Status::new(grants.contains("SERVICE_ACCESS"), has_configured_services(db).await?),
        connections: Status::new(
            grants.contains("CONNECTION_EDIT"),
            (queries.messaging)(db, owner).await?,
        ),
        agents: Status::new(
            grants.contains("AGENT_EDIT"),
            has_configured_agents(db, owner).await?,
        ),
        skills: Status::new(skills_access, has_configured_skills(db).await?),
        processes: Status::new(processes_access, has_configured_processes(db, owner).await?),
        skills_access,
        processes_access,
    })
}
