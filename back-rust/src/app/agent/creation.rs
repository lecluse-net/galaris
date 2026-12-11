//! A new Agent and its required resources are committed together.

use axum::{
    Extension, Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::Value;
use sqlx::{Acquire, PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::{DEFAULT_CREATION_DRIVER, management_read::profile_in, team_membership};
use crate::core::{
    authorize,
    dbadmin::DbAdminError,
    http::{ApiError, AppState, localized},
    user::{Actor, lock_account_sharing},
};

pub(super) mod editorial;
pub(super) mod preferences;

const EDIT: &[&str] = &["AGENT_EDIT"];
const MANAGE_ALL: &[&str] = &["AGENT_MANAGE_ALL"];
const TEAM_PRIVILEGES: [&str; 2] = ["TEAM_ACCESS", "TEAM_MEMBERS_EDIT"];

pub(crate) type Initializer = fn(&mut PgConnection, i32) -> BoxFuture<'_, Result<(), DbAdminError>>;
pub(crate) type DocumentAccess =
    fn(&mut PgConnection, i32) -> BoxFuture<'_, Result<(), sqlx::Error>>;
pub(crate) type Retrospective = for<'a, 'pool> fn(
    &'a mut Transaction<'pool, Postgres>,
    &'a Actor,
    i32,
    &'a HeaderMap,
) -> BoxFuture<'a, Result<Option<Uuid>, ApiError>>;

/// Bootstrap supplies the owners of the required effects. No best-effort hooks.
#[derive(Clone, Copy)]
pub(crate) struct Initializers {
    pub(crate) skills: Initializer,
    pub(crate) retrospective: Retrospective,
    pub(crate) document: DocumentAccess,
    pub(crate) services: Initializer,
    pub(crate) agent_team: team_membership::Project,
}

pub(crate) fn routes(initializers: Initializers) -> Router<AppState> {
    Router::new()
        .route("/api/agents", post(create))
        .layer(Extension(initializers))
}

#[derive(Deserialize)]
struct AgentCreate {
    user_id: Option<i32>,
    title_id: i32,
    code: String,
    first_name: String,
    last_name: Option<String>,
    personality: Option<String>,
    job_description: Option<String>,
    job_title: Option<String>,
    agent_driver: Option<String>,
    profile_id: Option<i32>,
    fallback_profile_id: Option<i32>,
    voice: Option<String>,
    #[serde(default)]
    team_ids: Vec<i32>,
}

impl AgentCreate {
    fn decode(value: Value, headers: &HeaderMap) -> Result<Self, ApiError> {
        editorial::check_contract(&value, headers)?;
        let mut data: Self = serde_json::from_value(value).map_err(|_| invalid_body(headers))?;
        if data.first_name.trim().is_empty()
            || data.first_name.contains('\0')
            || [data.last_name.as_deref(), data.job_title.as_deref()]
                .into_iter()
                .flatten()
                .any(|value| value.contains('\0'))
        {
            return Err(invalid_body(headers));
        }
        data.code = data.code.trim().to_owned();
        if data.code.is_empty()
            || data.code.len() > 50
            || !data
                .code
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                localized(
                    headers,
                    [
                        "Choose a code of 1–50 ASCII letters, digits, hyphens or underscores",
                        "Choisissez un code de 1 à 50 lettres ASCII, chiffres, tirets ou soulignements",
                        "代码必须包含 1–50 个 ASCII 字母、数字、连字符或下划线",
                    ],
                ),
            ));
        }
        data.personality = editorial::normalize(data.personality, headers)?;
        data.job_description = editorial::normalize(data.job_description, headers)?;
        data.job_title = data.job_title.filter(|title| !title.is_empty());
        data.team_ids.sort_unstable();
        data.team_ids.dedup();
        Ok(data)
    }

    fn driver(&self, headers: &HeaderMap) -> Result<&'static str, ApiError> {
        match self.agent_driver.as_deref() {
            None | Some("") => Ok(DEFAULT_CREATION_DRIVER),
            Some("internal") => Ok("internal"),
            Some("claude_embedded") => Ok("claude_embedded"),
            Some(_) => Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                localized(
                    headers,
                    [
                        "Create the agent with an embedded Harness before installing a different one",
                        "Créez l’agent avec un harnais embarqué avant d’en installer un autre",
                        "请先使用嵌入式运行框架创建智能体，再安装其他框架",
                    ],
                ),
            )),
        }
    }
}

async fn create(
    State(state): State<AppState>,
    Extension(initializers): Extension<Initializers>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    let Json(body) = body.map_err(|_| invalid_body(&headers))?;
    let data = AgentCreate::decode(body, &headers)?;
    let driver = data.driver(&headers)?;
    let mut db = state.pool.begin().await?;
    lock_account_sharing(&mut db).await?;
    if actor.web_session {
        actor.lock_web_session(&mut db, &headers).await?;
    }
    require_locked(&mut db, &actor, &headers, EDIT).await?;
    let global = authorize::lock_any(&mut db, actor.user.id, actor.role_id, MANAGE_ALL).await?;
    let manager = data.user_id.unwrap_or(actor.user.id);
    if manager != actor.user.id && !global {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                &headers,
                [
                    "Only a global Agent manager can assign another human manager",
                    "Seul un gestionnaire global des agents peut désigner un autre gestionnaire humain",
                    "只有全局智能体管理者可以指定其他人工管理者",
                ],
            ),
        ));
    }
    if !data.team_ids.is_empty() {
        for privilege in TEAM_PRIVILEGES {
            require_locked(&mut db, &actor, &headers, &[privilege]).await?;
        }
    }
    let voice = preferences::validate(&mut db, manager, &data, &headers).await?;
    reserve_code(&mut db, &data.code, &headers).await?;
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents
           (user_id,title_id,code,first_name,last_name,personality,job_description,job_title,
            agent_driver,profile_id,fallback_profile_id,voice,created_by)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13) RETURNING id",
    )
    .bind(manager)
    .bind(data.title_id)
    .bind(&data.code)
    .bind(&data.first_name)
    .bind(data.last_name.as_deref().unwrap_or_default())
    .bind(&data.personality)
    .bind(&data.job_description)
    .bind(&data.job_title)
    .bind(driver)
    .bind(data.profile_id)
    .bind(data.fallback_profile_id)
    .bind(voice)
    .bind(actor.user.id)
    .fetch_one(&mut *db)
    .await
    .map_err(|error| {
        if code_conflict(&error) {
            unavailable_code(&headers)
        } else {
            error.into()
        }
    })?;
    for team in data.team_ids {
        team_membership::set_membership(
            &mut db,
            initializers.agent_team,
            actor.user.id,
            team,
            id,
            true,
        )
        .await?;
    }
    (initializers.skills)(&mut db, id)
        .await
        .map_err(|error| provisioning_failed("skill assignments", error))?;
    (initializers.retrospective)(&mut db, &actor, id, &headers).await?;
    (initializers.document)(&mut db, id).await?;
    (initializers.services)(&mut db, id)
        .await
        .map_err(|error| provisioning_failed("mandatory service connections", error))?;
    let profile = profile_in(&mut db, actor.user.id, global, id)
        .await?
        .ok_or_else(ApiError::internal)?;
    db.commit().await?;
    Ok((StatusCode::CREATED, Json(profile)))
}

pub(super) async fn require_locked(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<(), ApiError> {
    if authorize::lock_any(db, actor.user.id, actor.role_id, privileges).await? {
        return Ok(());
    }
    let detail = localized(
        headers,
        ["Missing privilege", "Privilège manquant", "缺少权限"],
    );
    Err(ApiError::new(
        StatusCode::FORBIDDEN,
        format!("{detail}: {privileges:?}"),
    ))
}

pub(super) fn invalid_body(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid agent attributes",
                "Attributs d’agent invalides",
                "智能体属性无效",
            ],
        ),
    )
}

fn unavailable_code(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        localized(
            headers,
            [
                "This agent code is already used",
                "Ce code d’agent est déjà utilisé",
                "此智能体代码已被使用",
            ],
        ),
    )
}

fn code_conflict(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|db| db.is_unique_violation() && db.constraint() == Some("ix_agents_code"))
}

async fn reserve_code(
    db: &mut Transaction<'_, Postgres>,
    code: &str,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let existing: Option<(i32, bool)> =
        sqlx::query_as("SELECT id,deleted_at IS NULL FROM public.agents WHERE code=$1 FOR UPDATE")
            .bind(code)
            .fetch_optional(&mut **db)
            .await?;
    let Some((id, live)) = existing else {
        return Ok(());
    };
    if live {
        return Err(unavailable_code(headers));
    }
    release_code(db, id, code, headers).await
}

/// Keep the archived row and its references, while freeing its public code.
pub(super) async fn release_code(
    db: &mut Transaction<'_, Postgres>,
    id: i32,
    code: &str,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let prefix: String = code.chars().take(39).collect();
    for _ in 0..5 {
        let suffix = Uuid::new_v4().simple().to_string();
        let replaced = format!("{prefix}_{}", &suffix[..10]);
        let mut savepoint = db.begin().await?;
        match sqlx::query("UPDATE public.agents SET code=$2 WHERE id=$1")
            .bind(id)
            .bind(replaced)
            .execute(&mut *savepoint)
            .await
        {
            Ok(_) => return Ok(savepoint.commit().await?),
            Err(error) if code_conflict(&error) => savepoint.rollback().await?,
            Err(error) => return Err(error.into()),
        }
    }
    Err(unavailable_code(headers))
}

fn provisioning_failed(stage: &'static str, error: DbAdminError) -> ApiError {
    tracing::error!(stage, cause = %error, "Agent initialization rolled back");
    ApiError::internal()
}

#[cfg(test)]
mod tests;
