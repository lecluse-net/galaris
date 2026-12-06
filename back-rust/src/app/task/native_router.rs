use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::agent::contracts::InferenceError,
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

use super::{
    native_control::{self, QUEUED_CHAT_LINK},
    native_create::{self, TaskCreate},
    native_text::{self, LaunchError, WORKER},
};

const EDIT: &str = "TASK_EDIT";
const ACCESS: &str = "TASK_ACCESS";
const MANAGE_ALL: &str = "AGENT_MANAGE_ALL";

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/tasks", post(create))
        .route("/api/tasks/{task_id}", get(read))
        .route("/api/tasks/{task_id}/full", get(read))
        .route("/api/tasks/{task_id}/run", post(run))
        .route("/api/tasks/{task_id}/cancel", post(cancel))
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(body): Json<TaskCreate>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[EDIT]).await?;
    if headers
        .get("x-editorial-profile-version")
        .is_none_or(|value| value != "1")
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            localized(
                &headers,
                [
                    "Editorial HTML profile 1 is required. Reload the application and preserve your draft before retrying.",
                    "Le profil HTML éditorial 1 est requis. Rechargez l’application en conservant votre brouillon avant de réessayer.",
                    "此操作需要编辑 HTML 配置版本 1。请保留草稿，重新加载应用后再试。",
                ],
            ),
        ));
    }
    let mut transaction = state.pool.begin().await?;
    let manage_all = lock_scope(&mut transaction, &actor, &[EDIT], &headers).await?;
    let task_id = native_create::create_in(
        &mut transaction,
        body,
        actor.user.id,
        manage_all,
        state.encryption.as_deref(),
    )
    .await
    .map_err(|error| map_error(error, &headers))?;
    let task = task_projection(
        &mut transaction,
        actor.user.id,
        manage_all,
        task_id,
        &headers,
    )
    .await?;
    transaction.commit().await?;
    Ok((StatusCode::CREATED, Json(task)))
}

async fn run(
    State(state): State<AppState>,
    actor: Actor,
    Path(task_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[EDIT]).await?;
    native_text::launch(
        &state.pool,
        task_id,
        actor.user.id,
        actor.role_id,
        state.encryption.as_deref(),
    )
    .await
    .map_err(|error| map_error(error, &headers))?;
    task_response(&state, &actor, task_id, &[EDIT], &headers).await
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    Path(task_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[ACCESS, EDIT]).await?;
    task_response(&state, &actor, task_id, &[ACCESS, EDIT], &headers).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskCommand {
    expected_revision: i32,
}

async fn cancel(
    State(state): State<AppState>,
    actor: Actor,
    Path(task_id): Path<Uuid>,
    headers: HeaderMap,
    Json(command): Json<TaskCommand>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[EDIT]).await?;
    if command.expected_revision < 1 {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "The expected task revision must be positive.",
                    "La révision attendue de la tâche doit être positive.",
                    "预期的任务版本必须为正数。",
                ],
            ),
        ));
    }
    let message = localized(
        &headers,
        [
            "Task cancelled by the user.",
            "Tâche annulée par l’utilisateur.",
            "任务已由用户取消。",
        ],
    );
    native_control::cancel(
        &state.pool,
        task_id,
        actor.user.id,
        actor.role_id,
        command.expected_revision,
        message,
    )
    .await
    .map_err(|error| map_error(error, &headers))?;
    task_response(&state, &actor, task_id, &[EDIT], &headers).await
}

async fn task_response(
    state: &AppState,
    actor: &Actor,
    task_id: Uuid,
    privileges: &[&str],
    headers: &HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let mut transaction = state.pool.begin().await?;
    let manage_all = lock_scope(&mut transaction, actor, privileges, headers).await?;
    let task = task_projection(
        &mut transaction,
        actor.user.id,
        manage_all,
        task_id,
        headers,
    )
    .await?;
    transaction.commit().await?;
    Ok(Json(task))
}

async fn lock_scope(
    transaction: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    privileges: &[&str],
    headers: &HeaderMap,
) -> Result<bool, ApiError> {
    if !authorize::lock_any(transaction, actor.user.id, actor.role_id, privileges).await? {
        return Err(forbidden(headers));
    }
    Ok(authorize::lock_any(transaction, actor.user.id, actor.role_id, &[MANAGE_ALL]).await?)
}

async fn task_projection(
    transaction: &mut Transaction<'_, Postgres>,
    user_id: i32,
    manage_all: bool,
    task_id: Uuid,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    // The Rust text scheduler owns the tool-free result projection. Only a
    // current scope and its own irreversibly recorded attempts expose results.
    let query = format!(
        "SELECT to_jsonb(visible)-'native_dispatch'-'queued_chat',
                visible.native_dispatch OR visible.queued_chat FROM (
             SELECT t.id, t.revision, t.label, t.objective,
               'text/html' AS objective_media_type, 'rich-text' AS content_profile,
               1 AS content_profile_version, t.status, t.status AS outcome, t.paused, t.ai,
               t.feedback, t.cost, t.effort, t.forced_route, t.forced_effort,
               t.reasoning_effort_override, t.auto_approve, t.agent_id, t.goal_id, t.topic_id,
               t.requester_agent_id, t.requester_user_id, t.contact_memory_item_id,
               t.messenger_connection_id, t.messenger_message_id, t.message_platform, t.message_group_id,
               t.dispatch_result, t.execution_result, t.data, t.messages, t.parent_id, t.source_task_id,
               t.plan, t.created_at, t.created_by, t.updated_at, t.updated_by, t.deleted_at, t.deleted_by,
               NULL::text AS coordination_type, false AS is_coordination, true AS execution_expected,
               NULL::uuid AS resolved_by_task_id,
               COALESCE(t.status='CREATE' AND t.lease_owner=$4 AND t.lease_token IS NOT NULL,false)
                 AS native_dispatch, queued.id IS NOT NULL AS queued_chat
             FROM public.tasks t
             JOIN public.agents a ON a.id=t.agent_id AND a.deleted_at IS NULL
             LEFT JOIN LATERAL ({QUEUED_CHAT_LINK}) queued ON true
             WHERE t.id=$1 AND t.deleted_at IS NULL AND ($3 OR a.user_id=$2)
               AND ((SELECT attempt.worker_id FROM public.task_attempts attempt
                     WHERE attempt.task_id=t.id ORDER BY attempt.attempt_number DESC LIMIT 1)=$4
                     AND (t.status NOT IN ('CREATE','EXEC') OR t.lease_owner=$4)
                    OR queued.id IS NOT NULL
                    OR (t.status='CREATE' AND t.attempt_count=0 AND t.execution_result IS NULL
                        AND NOT EXISTS (SELECT FROM public.task_attempts attempt
                                        WHERE attempt.task_id=t.id)))
             FOR SHARE OF t, a
         ) visible",
    );
    let (task, admitted) = sqlx::query_as::<_, (Value, bool)>(&query)
        .bind(task_id)
        .bind(user_id)
        .bind(manage_all)
        .bind(WORKER)
        .fetch_optional(&mut **transaction)
        .await?
        .ok_or_else(|| not_found(headers))?;
    if task["status"] == "CREATE"
        && !admitted
        && !task["data"].is_null()
        && !native_text::text_metadata(&task["data"])
    {
        return Err(not_found(headers));
    }
    Ok(task)
}

fn map_error(error: LaunchError, headers: &HeaderMap) -> ApiError {
    match error {
        LaunchError::InvalidInput => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                headers,
                [
                    "The task label, objective or requested reasoning effort is invalid.",
                    "Le libellé, l’objectif ou l’effort de raisonnement de la tâche est invalide.",
                    "任务标签、目标或所选推理强度无效。",
                ],
            ),
        ),
        LaunchError::Forbidden => forbidden(headers),
        LaunchError::NotFound => not_found(headers),
        LaunchError::Conflict => ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "The task state or revision conflicts with this command.",
                    "L’état ou la révision de la tâche est incompatible avec cette commande.",
                    "任务状态或版本与此命令冲突。",
                ],
            ),
        ),
        LaunchError::Unsupported => ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "This task requires an execution mode unavailable in Rust.",
                    "Cette tâche requiert un mode d’exécution indisponible dans Rust.",
                    "Rust 后端尚不支持此任务执行模式。",
                ],
            ),
        ),
        LaunchError::Inference(InferenceError::BudgetExhausted) => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            localized(
                headers,
                [
                    "The inference budget is exhausted.",
                    "Le budget d’inférence est épuisé.",
                    "推理预算已耗尽。",
                ],
            ),
        ),
        LaunchError::Inference(
            InferenceError::ModelNotFound
            | InferenceError::Unavailable(_)
            | InferenceError::InvalidRequest(_),
        ) => ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "The task model or execution mode is unavailable.",
                    "Le modèle ou le mode d’exécution de la tâche est indisponible.",
                    "任务模型或执行模式不可用。",
                ],
            ),
        ),
        LaunchError::Inference(error) => {
            tracing::warn!(%error, "Could not admit native text Task");
            ApiError::internal()
        }
        LaunchError::Storage(error) => error.into(),
    }
}

#[cfg(test)]
mod tests;

fn forbidden(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        localized(
            headers,
            [
                "Task access denied.",
                "Accès à la tâche refusé.",
                "无权访问任务。",
            ],
        ),
    )
}

fn not_found(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            ["Task not found.", "Tâche introuvable.", "未找到任务。"],
        ),
    )
}
