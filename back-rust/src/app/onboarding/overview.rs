use serde::Serialize;
use sqlx::PgConnection;

use crate::{
    app::{
        agent::setup_status::has_configured_agents, llm::setup_status::has_configured_chat_model,
        messenger::setup_status::has_configured_messaging,
        process::setup_status::has_configured_processes,
        services::setup_status::has_configured_services, skill::has_configured_skills,
    },
    core::{authorize, params, user::Actor},
};

#[derive(Serialize)]
struct Status {
    show: bool,
    has_privilege: bool,
    has_data: bool,
}

impl Status {
    fn new(has_privilege: bool, has_data: bool) -> Self {
        Self {
            show: has_privilege && !has_data,
            has_privilege,
            has_data,
        }
    }
}

#[derive(Serialize)]
pub(super) struct Overview {
    language_configured: bool,
    llm_provider: Status,
    tools: Status,
    connections: Status,
    agents: Status,
    skills: Status,
    processes: Status,
    // Existing clients still consume these aliases.
    skills_access: bool,
    processes_access: bool,
}

pub(super) async fn load(db: &mut PgConnection, actor: &Actor) -> Result<Overview, sqlx::Error> {
    let global = authorize::check_any_in(&mut *db, actor, &["AGENT_MANAGE_ALL"]).await?;
    let owner = (!global).then_some(actor.user.id);
    let can_configure_llm =
        authorize::check_any_in(&mut *db, actor, &["LLM_PROVIDER_EDIT"]).await?;
    let can_access_services = authorize::check_any_in(&mut *db, actor, &["SERVICE_ACCESS"]).await?;
    let can_configure_connections =
        authorize::check_any_in(&mut *db, actor, &["CONNECTION_EDIT"]).await?;
    let can_configure_agents = authorize::check_any_in(&mut *db, actor, &["AGENT_EDIT"]).await?;
    let skills_access = authorize::check_any_in(
        &mut *db,
        actor,
        &["SKILL_ACCESS", "SKILL_EDIT", "SKILL_ASSIGN"],
    )
    .await?;
    let processes_access = authorize::check_any_in(
        &mut *db,
        actor,
        &["PROCESS_READ", "PROCESS_LAUNCH", "PROCESS_ADMIN"],
    )
    .await?;

    // Data state is independent of permission to act on an unfinished step.
    // Agent-backed scopes are ownership scopes, not dialogue/team membership.
    Ok(Overview {
        language_configured: params::stored_value_in(&mut *db, "DEFAULT_LANGUAGE")
            .await?
            .is_some_and(|language| !language.is_empty()),
        llm_provider: Status::new(can_configure_llm, has_configured_chat_model(db).await?),
        tools: Status::new(can_access_services, has_configured_services(db).await?),
        connections: Status::new(
            can_configure_connections,
            has_configured_messaging(db, owner).await?,
        ),
        agents: Status::new(
            can_configure_agents,
            has_configured_agents(db, owner).await?,
        ),
        skills: Status::new(skills_access, has_configured_skills(db).await?),
        processes: Status::new(processes_access, has_configured_processes(db, owner).await?),
        skills_access,
        processes_access,
    })
}
