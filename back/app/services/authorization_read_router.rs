use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::inference::contracts::InferenceError,
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

use super::authorization_read::{self, Detail, Filter, Page, Scope, Titles};

#[cfg(test)]
#[path = "tests/support/authorization_read_router/coexist.rs"]
pub(super) mod coexist;

const READ: &[&str] = &[
    "PERMISSION_ACCESS",
    "PERMISSION_DECIDE",
    "PERMISSION_REVOKE",
];
const DECIDE: &[&str] = &["PERMISSION_DECIDE"];
const REVOKE: &[&str] = &["PERMISSION_REVOKE"];
const REVIEW_GRANTS: &[&str] = &[
    "PERMISSION_ACCESS",
    "PERMISSION_DECIDE",
    "PERMISSION_REVOKE",
    "AGENT_MANAGE_ALL",
];

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .merge(super::runtime_permissions::routes())
        .route("/api/services/action-authorizations", get(list))
        .route("/api/services/action-authorizations/{id}", get(detail))
        .route(
            "/api/services/action-authorizations/{id}/answer",
            post(answer),
        )
        .route(
            "/api/services/action-authorizations/{id}/cancel",
            post(cancel),
        )
}

#[derive(Deserialize)]
#[serde(default)]
struct ListQuery {
    agent_id: Option<i32>,
    status: Option<String>,
    q: String,
    offset: usize,
    limit: usize,
}

impl Default for ListQuery {
    fn default() -> Self {
        Self {
            agent_id: None,
            status: None,
            q: String::new(),
            offset: 0,
            limit: 50,
        }
    }
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Result<Json<Page>, ApiError> {
    let (mut db, scope) = authorize_reader(&state, &actor, &headers).await?;
    if query.limit < 1
        || query
            .status
            .as_ref()
            .is_some_and(|status| status.contains('\0'))
    {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "Invalid authorization filters.",
                    "Filtres d’autorisation invalides.",
                    "授权筛选条件无效。",
                ],
            ),
        ));
    }
    let page = authorization_read::list(
        &mut db,
        state.encryption.as_deref(),
        scope,
        Filter {
            agent_id: query.agent_id,
            status: query.status.as_deref(),
            search: &query.q,
            offset: query.offset,
            limit: query.limit,
        },
        titles(&actor, &headers),
    )
    .await
    .map_err(|_| ApiError::internal())?;
    db.commit().await?;
    Ok(Json(page))
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Detail>, ApiError> {
    let (mut db, scope, can_decide, can_revoke) = review_session(&state, &actor, &headers).await?;
    let detail = authorization_read::detail(
        &mut db,
        state.encryption.as_deref(),
        scope,
        id,
        titles(&actor, &headers),
        can_decide.then(|| {
            language_text(
                &actor,
                &headers,
                [
                    "This decision applies only to the action shown here.",
                    "Cette décision concerne uniquement l’action décrite ici.",
                    "此决定仅适用于本次操作。",
                ],
            )
        }),
        can_decide.then(|| {
            language_text(
                &actor,
                &headers,
                [
                    "You can decide for this action or remember the choice for this function on its Service connection.",
                    "Vous pouvez décider pour cette action ou mémoriser le choix pour cette fonction sur sa connexion au Service.",
                    "您可以仅决定本次操作，也可以为该服务连接上的此功能记住此选择。",
                ],
            )
        }),
        can_decide.then(||language_text(&actor,&headers,[
            "You can remember this decision for this agent and action while its Harness configuration stays the same.",
            "Vous pouvez mémoriser cette décision pour cet agent et cette action tant que la configuration du harnais reste identique.",
            "在此代理的运行配置保持不变时，可以为这一操作记住此决定。"
        ])),
        can_revoke,
    )
    .await
    .map_err(|_| ApiError::internal())?
    .ok_or_else(|| not_found(&headers))?;
    db.commit().await?;
    Ok(Json(detail))
}

#[derive(Deserialize)]
#[serde(try_from = "Map<String, Value>")]
struct ActionAnswer {
    approved: bool,
    remember: bool,
}

impl TryFrom<Map<String, Value>> for ActionAnswer {
    type Error = &'static str;

    fn try_from(body: Map<String, Value>) -> Result<Self, Self::Error> {
        let approved = body
            .get("approved")
            .and_then(pydantic_boolean)
            .ok_or("approved must be a boolean")?;
        let remember = match body.get("remember") {
            Some(value) => pydantic_boolean(value).ok_or("remember must be a boolean")?,
            None => false,
        };
        Ok(Self { approved, remember })
    }
}

// Match the existing Python request's boolean coercion for JSON clients.
fn pydantic_boolean(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(value) => Some(*value),
        Value::Number(value) => match value.as_f64() {
            Some(0.0) => Some(false),
            Some(1.0) => Some(true),
            _ => None,
        },
        Value::String(value) => match value.to_ascii_lowercase().as_str() {
            "1" | "true" | "t" | "yes" | "y" | "on" => Some(true),
            "0" | "false" | "f" | "no" | "n" | "off" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

#[derive(Serialize)]
struct Accepted {
    accepted: bool,
}

#[derive(Serialize)]
struct Cancelled {
    cancelled: bool,
}

async fn cancel(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Cancelled>, ApiError> {
    actor.require_web_session(&headers)?;
    let mut db = state.pool.begin().await?;
    let scope = authorize_revoker(&mut db, &actor, &headers).await?;
    match authorization_read::cancel(&mut db, state.encryption.as_deref(), scope, &actor, id).await
    {
        Ok(Some(true)) => {
            crate::app::services::providers::messenger::choices::sync_authorizations(&mut db, Some(id)).await?;
            db.commit().await?;
            Ok(Json(Cancelled { cancelled: true }))
        }
        Ok(None) => {
            db.rollback().await?;
            let mut db = state
                .pool
                .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
                .await?;
            let scope = authorize_revoker(&mut db, &actor, &headers).await?;
            let closed = authorization_read::has_closed_cancellation_target(
                &mut db,
                state.encryption.as_deref(),
                scope,
                id,
            )
            .await
            .map_err(|_| ApiError::internal())?;
            db.commit().await?;
            Err(if closed {
                cancellation_closed(&headers)
            } else {
                not_found(&headers)
            })
        }
        Ok(Some(false)) | Err(InferenceError::Forbidden) => Err(cancellation_closed(&headers)),
        Err(_) => Err(ApiError::internal()),
    }
}

async fn answer(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(decision): Json<ActionAnswer>,
) -> Result<Json<Accepted>, ApiError> {
    actor.require_web_session(&headers)?;
    let mut db = state.pool.begin().await?;
    let scope = authorize_decider(&mut db, &actor, &headers).await?;
    // The domain locks the room, agent, reviewer and action in that order
    // before applying a decision. This routing preflight takes no row locks.
    match authorization_read::answer(
        &mut db,
        state.encryption.as_deref(),
        scope,
        &actor,
        id,
        decision.approved,
        decision.remember,
    )
    .await
    {
        Ok(Some(true)) => {
            crate::app::services::providers::messenger::choices::sync_authorizations(&mut db, Some(id)).await?;
            db.commit().await?;
            Ok(Json(Accepted { accepted: true }))
        }
        Ok(None) => {
            db.rollback().await?;
            // The worker may have consumed the parked decision between the
            // initial lookup and the attempt to lock it. Verify the closed
            // decision with its exact proof in one fresh read snapshot.
            let mut db = state
                .pool
                .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
                .await?;
            let scope = authorize_decider(&mut db, &actor, &headers).await?;
            let recorded = authorization_read::has_recorded_answer(
                &mut db,
                state.encryption.as_deref(),
                scope,
                id,
            )
            .await
            .map_err(|_| ApiError::internal())?;
            db.commit().await?;
            Err(if recorded {
                closed(&headers)
            } else {
                not_found(&headers)
            })
        }
        Ok(Some(false)) | Err(InferenceError::Forbidden) => Err(closed(&headers)),
        Err(_) => Err(ApiError::internal()),
    }
}

async fn authorize_decider(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<Scope, ApiError> {
    authorize_action_role(
        db,
        actor,
        headers,
        DECIDE,
        [
            "Authorization decision denied.",
            "Décision d’autorisation refusée.",
            "无权决定授权。",
        ],
    )
    .await
}

async fn authorize_revoker(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<Scope, ApiError> {
    authorize_action_role(
        db,
        actor,
        headers,
        REVOKE,
        [
            "Authorization cancellation denied.",
            "Annulation de l’autorisation refusée.",
            "无权取消授权。",
        ],
    )
    .await
}

async fn authorize_action_role(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    permission: &[&str],
    denied: [&'static str; 3],
) -> Result<Scope, ApiError> {
    let grants = authorize::granted_codes_in(&mut **db, actor, REVIEW_GRANTS).await?;
    if actor.role_id.is_none() || !permission.iter().any(|code| grants.contains(*code)) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(headers, denied),
        ));
    }
    Ok(Scope {
        viewer: actor.user.id,
        manage_all: grants.contains("AGENT_MANAGE_ALL"),
    })
}

fn cancellation_closed(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        localized(
            headers,
            [
                "The action is already closed or dispatched.",
                "L’action est déjà close ou exécutée.",
                "操作已关闭或已执行。",
            ],
        ),
    )
}

fn closed(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        localized(
            headers,
            [
                "Authorization already closed or approver no longer authorized.",
                "Autorisation déjà close ou approbateur désormais non autorisé.",
                "授权已关闭或审批者已失去权限。",
            ],
        ),
    )
}

fn not_found(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "Authorization not found.",
                "Autorisation introuvable.",
                "找不到授权。",
            ],
        ),
    )
}

pub(super) async fn authorize_reader<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(Transaction<'a, Postgres>, Scope), ApiError> {
    let (db, scope, _, _) = review_session(state, actor, headers).await?;
    Ok((db, scope))
}

async fn review_session<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(Transaction<'a, Postgres>, Scope, bool, bool), ApiError> {
    actor.require_web_session(headers)?;
    let mut db = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    let grants = authorize::granted_codes_in(&mut *db, actor, REVIEW_GRANTS).await?;
    if !READ.iter().any(|code| grants.contains(*code)) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                headers,
                [
                    "Authorization access denied.",
                    "Accès aux autorisations refusé.",
                    "无权查看授权。",
                ],
            ),
        ));
    }
    Ok((
        db,
        Scope {
            viewer: actor.user.id,
            manage_all: grants.contains("AGENT_MANAGE_ALL"),
        },
        actor.role_id.is_some() && grants.contains("PERMISSION_DECIDE"),
        actor.role_id.is_some() && grants.contains("PERMISSION_REVOKE"),
    ))
}

fn titles(actor: &Actor, headers: &HeaderMap) -> Titles {
    titles_for(actor.user.language.as_deref(),headers)
}

pub(super) fn titles_for(language:Option<&str>, headers:&HeaderMap)->Titles{
    Titles {
        create_service_skill: translated(
            language,
            headers,
            [
                "Create a shared Service skill",
                "Créer une compétence de Service partagée",
                "创建共享服务技能",
            ],
        ),
        create_file: translated(
            language,
            headers,
            [
                "Create a private JSON document",
                "Créer un document JSON privé",
                "创建私有 JSON 文档",
            ],
        ),
        set_harness: translated(
            language,
            headers,
            [
                "Assign a Harness",
                "Affecter un harnais",
                "分配智能体运行环境",
            ],
        ),
        reset_harness: translated(
            language,
            headers,
            [
                "Restore an embedded Harness",
                "Rétablir un harnais intégré",
                "恢复内置智能体运行环境",
            ],
        ),
        agents: translated(
            language,
            headers,
            [
                "Read the shared agent directory",
                "Consulter l’annuaire partagé des agents",
                "查看共享智能体目录",
            ],
        ),
        list: translated(
            language,
            headers,
            [
                "Read the shared team directory",
                "Consulter l’annuaire partagé des équipes",
                "查看共享团队目录",
            ],
        ),
        members: translated(
            language,
            headers,
            [
                "Read members of a shared team",
                "Consulter les membres d’une équipe partagée",
                "查看共享团队的成员",
            ],
        ),
    }
}

fn language_text(actor: &Actor, headers: &HeaderMap, messages: [&'static str; 3]) -> &'static str {
    translated(actor.user.language.as_deref(),headers,messages)
}

fn translated(language:Option<&str>,headers:&HeaderMap,messages:[&'static str;3])->&'static str {
    match language {
        Some("en") => messages[0],
        Some("fr") => messages[1],
        Some("zh") => messages[2],
        _ => localized(headers, messages),
    }
}

#[cfg(test)]
#[path = "tests/authorization_read_router/mod.rs"]
mod tests;
