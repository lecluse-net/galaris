//! Edit the Agent profile without replacing its identity or runtime.

use axum::{
    Extension, Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::put,
};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use sqlx::{FromRow, PgConnection};

use super::{
    creation::{editorial, invalid_body, preferences, require_locked},
    management_read::profile_in,
    manager_transfer::{ProjectTransfer, transfer_in},
    policy::DriverPolicy,
    team_membership,
};
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::{Actor, lock_account_sharing},
};

const EDIT: &[&str] = &["AGENT_EDIT"];
const GLOBAL: &[&str] = &["AGENT_MANAGE_ALL"];

pub(crate) type SkillCatalogueLock =
    fn(&mut PgConnection) -> BoxFuture<'_, Result<(), sqlx::Error>>;
pub(crate) type SkillRefresh = fn(&mut PgConnection, i32) -> BoxFuture<'_, Result<(), sqlx::Error>>;

#[derive(Clone, Copy)]
pub(crate) struct Projections {
    pub(crate) lock_skills: SkillCatalogueLock,
    pub(crate) refresh_skills: SkillRefresh,
    pub(crate) manager_transfer: ProjectTransfer,
    pub(crate) agent_team: team_membership::Project,
}

pub(crate) fn routes(projections: Projections) -> Router<AppState> {
    Router::new()
        .route("/api/agents/{id}", put(update))
        .layer(Extension(projections))
}

#[derive(Default)]
enum Field<T> {
    #[default]
    Omitted,
    Set(Option<T>),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Field<T> {
    fn deserialize<D: Deserializer<'de>>(data: D) -> Result<Self, D::Error> {
        Option::<T>::deserialize(data).map(Self::Set)
    }
}

impl<T> Field<T> {
    fn apply(self, target: &mut Option<T>) {
        if let Self::Set(value) = self {
            *target = value;
        }
    }

    fn required(self, headers: &HeaderMap) -> Result<Option<T>, ApiError> {
        match self {
            Self::Omitted => Ok(None),
            Self::Set(Some(value)) => Ok(Some(value)),
            Self::Set(None) => Err(invalid_body(headers)),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AgentUpdate {
    user_id: Field<i32>,
    team_ids: Field<Vec<i32>>,
    code: Field<String>,
    agent_driver: Field<String>,
    title_id: Field<i32>,
    first_name: Field<String>,
    last_name: Field<String>,
    personality: Field<String>,
    job_description: Field<String>,
    job_title: Field<String>,
    profile_id: Field<i32>,
    fallback_profile_id: Field<i32>,
    voice: Field<String>,
}

#[derive(FromRow)]
struct CurrentAgent {
    user_id: i32,
    code: String,
    agent_driver: String,
    #[sqlx(flatten)]
    fields: Fields,
}

#[derive(Clone, FromRow, PartialEq, Eq)]
struct Fields {
    title_id: i32,
    first_name: String,
    last_name: String,
    personality: Option<String>,
    job_description: Option<String>,
    job_title: Option<String>,
    profile_id: Option<i32>,
    fallback_profile_id: Option<i32>,
    voice: Option<String>,
}

async fn update(
    State(state): State<AppState>,
    Extension(project): Extension<Projections>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    payload: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    let Json(payload) = payload.map_err(|_| invalid_body(&headers))?;
    let mut db = state.pool.begin().await?;
    lock_account_sharing(&mut db).await?;
    if actor.web_session {
        actor.lock_web_session(&mut db, &headers).await?;
    }
    require_locked(&mut db, &actor, &headers, EDIT).await?;
    let global = authorize::lock_any(&mut db, actor.user.id, actor.role_id, GLOBAL).await?;
    // Skills owns a catalogue-before-Agent lock order, even when the Agent is
    // only locked NO KEY UPDATE here. Never wait for its catalogue afterwards.
    (project.lock_skills)(&mut db).await?;
    let current = sqlx::query_as::<_, CurrentAgent>(
        "SELECT user_id,code,agent_driver,title_id,first_name,last_name,personality,job_description,
                job_title,profile_id,fallback_profile_id,voice
         FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?;
    if !global
        && current
            .as_ref()
            .is_none_or(|agent| agent.user_id != actor.user.id)
    {
        return Err(denied(&headers));
    }
    let current = current.ok_or_else(|| missing(&headers))?;
    editorial::check_contract(&payload, &headers)?;
    let mut data: AgentUpdate =
        serde_json::from_value(payload).map_err(|_| invalid_body(&headers))?;
    let manager = std::mem::take(&mut data.user_id).required(&headers)?;
    if !global && manager.is_some_and(|manager| manager != actor.user.id) {
        return Err(denied(&headers));
    }
    let teams = std::mem::take(&mut data.team_ids).required(&headers)?;
    if teams.is_some() {
        for privilege in ["TEAM_ACCESS", "TEAM_MEMBERS_EDIT"] {
            require_locked(&mut db, &actor, &headers, &[privilege]).await?;
        }
    }
    validate_identity(&current, &data, &headers)?;
    let fields = fill_fields(&mut db, &current.fields, data, &headers).await?;
    if fields != current.fields {
        save_fields(&mut db, id, actor.user.id, fields).await?;
    }
    if let Some(teams) = teams {
        replace_teams(
            &mut db,
            project.agent_team,
            actor.user.id,
            id,
            teams,
            &headers,
        )
        .await?;
    }
    if let Some(manager) = manager {
        transfer_in(
            &mut db,
            &actor,
            &headers,
            id,
            manager,
            project.manager_transfer,
        )
        .await?;
    }
    (project.refresh_skills)(&mut db, id).await?;
    let profile = profile_in(&mut db, actor.user.id, global, id)
        .await?
        .ok_or_else(ApiError::internal)?;
    db.commit().await?;
    Ok(Json(profile))
}

fn validate_identity(
    current: &CurrentAgent,
    data: &AgentUpdate,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if let Field::Set(code) = &data.code {
        let valid = code.as_deref().map(str::trim).is_some_and(|code| {
            code == current.code
                && !code.is_empty()
                && code.len() <= 50
                && code
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        });
        if !valid {
            return Err(bad(
                headers,
                [
                    "The agent code is immutable",
                    "Le code de l’agent ne peut pas être modifié",
                    "智能体代码不可更改",
                ],
            ));
        }
    }
    if let Field::Set(driver) = &data.agent_driver {
        let driver = driver
            .as_deref()
            .unwrap_or("internal")
            .trim()
            .to_ascii_lowercase();
        if driver != current.agent_driver || DriverPolicy::for_driver(Some(&driver)).is_err() {
            return Err(bad(
                headers,
                [
                    "Change the Harness through the Harness API, not the Agent profile",
                    "Modifiez le harnais dans l’API des harnais et non dans le profil de l’agent",
                    "请通过运行框架 API 更改运行框架，而非编辑智能体资料",
                ],
            ));
        }
    }
    Ok(())
}

async fn fill_fields(
    db: &mut PgConnection,
    current: &Fields,
    data: AgentUpdate,
    headers: &HeaderMap,
) -> Result<Fields, ApiError> {
    let mut fields = current.clone();
    match data.title_id {
        Field::Omitted => {}
        Field::Set(Some(title)) => {
            preferences::validate_title(db, title, headers).await?;
            fields.title_id = title;
        }
        Field::Set(None) => {
            return Err(bad(
                headers,
                ["Choose a title", "Choisissez un titre", "请选择称谓"],
            ));
        }
    }
    if let Some(first) = data.first_name.required(headers)? {
        if first.trim().is_empty() || first.contains('\0') {
            return Err(invalid_body(headers));
        }
        fields.first_name = first;
    }
    if let Field::Set(last) = data.last_name {
        let last = last.unwrap_or_default();
        if last.contains('\0') {
            return Err(invalid_body(headers));
        }
        fields.last_name = last;
    }
    if let Field::Set(personality) = data.personality {
        fields.personality = editorial::normalize(personality, headers)?;
    }
    if let Field::Set(description) = data.job_description {
        fields.job_description = editorial::normalize(description, headers)?;
    }
    if let Field::Set(title) = data.job_title {
        if title.as_ref().is_some_and(|title| title.contains('\0')) {
            return Err(invalid_body(headers));
        }
        fields.job_title = title.filter(|title| !title.is_empty());
    }
    let explicit_profile = |field: &Field<i32>| match field {
        Field::Set(value) => *value,
        Field::Omitted => None,
    };
    preferences::validate_profiles(
        db,
        [
            explicit_profile(&data.profile_id),
            explicit_profile(&data.fallback_profile_id),
        ],
        headers,
    )
    .await?;
    data.profile_id.apply(&mut fields.profile_id);
    data.fallback_profile_id
        .apply(&mut fields.fallback_profile_id);
    if let Field::Set(voice) = data.voice {
        fields.voice = preferences::validate_voice(db, voice.as_deref(), headers).await?;
    }
    Ok(fields)
}

async fn save_fields(
    db: &mut PgConnection,
    id: i32,
    actor: i32,
    fields: Fields,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.agents SET title_id=$2,first_name=$3,last_name=$4,personality=$5,job_description=$6,
           job_title=$7,profile_id=$8,fallback_profile_id=$9,voice=$10,updated_by=$11,
           updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(id)
    .bind(fields.title_id)
    .bind(fields.first_name)
    .bind(fields.last_name)
    .bind(fields.personality)
    .bind(fields.job_description)
    .bind(fields.job_title)
    .bind(fields.profile_id)
    .bind(fields.fallback_profile_id)
    .bind(fields.voice)
    .bind(actor)
    .execute(db)
    .await?;
    Ok(())
}

async fn replace_teams(
    db: &mut PgConnection,
    project_team: team_membership::Project,
    actor: i32,
    agent: i32,
    mut requested: Vec<i32>,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    requested.sort_unstable();
    requested.dedup();
    preferences::validate_teams(db, &requested, headers).await?;
    let previous: Vec<i32> = sqlx::query_scalar(
        "SELECT m.team_id FROM public.agent_teams m JOIN public.agent_groups g ON g.id=m.team_id
         WHERE m.agent_id=$1 AND g.deleted_at IS NULL ORDER BY m.team_id",
    )
    .bind(agent)
    .fetch_all(&mut *db)
    .await?;
    let mut affected = previous.clone();
    affected.extend(&requested);
    affected.sort_unstable();
    affected.dedup();
    for team in affected {
        let present = requested.binary_search(&team).is_ok();
        if present != previous.binary_search(&team).is_ok() {
            team_membership::set_membership(db, project_team, actor, team, agent, present).await?;
        }
    }
    Ok(())
}

fn missing(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            ["Agent not found", "Agent introuvable", "未找到智能体"],
        ),
    )
}

fn denied(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        localized(
            headers,
            [
                "Only the assigned manager or a global Agent manager can edit this agent",
                "Seul le gestionnaire désigné ou un gestionnaire global des agents peut modifier cet agent",
                "只有指定的管理者或全局智能体管理者可以编辑此智能体",
            ],
        ),
    )
}

fn bad(headers: &HeaderMap, details: [&str; 3]) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, localized(headers, details))
}

#[cfg(test)]
mod tests;
