use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::{delete, get, post, put},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::harness::contracts::InferenceError,
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

use super::{
    native_budget, native_control, native_cost,
    native_create::{self, WorkCreate},
    native_edit,
    native_read::{self, Filters, Listing, Scope},
    native_retention,
    native_text::{self, LaunchError},
};

const EDIT: &str = "WORK_EDIT";
const ACCESS: &str = "WORK_ACCESS";

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/work", get(list))
        .route("/api/work/recent", get(recent))
        .route("/api/work/active", get(active))
        .route("/api/work/active-agents", get(active_agents))
        .route("/api/work/{work_id}", get(read))
        .route("/api/work/{work_id}/full", get(read))
        .route("/api/work/{work_id}/children", get(children))
        .route("/api/work/{work_id}/costs", get(costs))
        .route("/api/work/{work_id}/budget", get(budget))
        .route("/api/work/cleanup", delete(cleanup))
        .route("/api/work/{work_id}/restore", post(restore))
        .route("/api/work", post(create))
        .route("/api/work/activity", post(activity))
        .route("/api/work/{work_id}", put(update).delete(remove))
        .route("/api/work/{work_id}/run", post(run))
        .route("/api/work/{work_id}/pause", post(pause))
        .route("/api/work/{work_id}/resume", post(run))
        .route("/api/work/{work_id}/retry", post(retry))
        .route("/api/work/{work_id}/recover-call", post(recover_call))
        .route("/api/work/{work_id}/cancel", post(cancel))
        .route("/api/work/{work_id}/force-terminate", post(force_terminate))
}

async fn cleanup(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pool.begin().await?;
    let scope = lock_scope(&mut tx, &actor, &["WORK_PURGE"], &headers).await?;
    let removed = native_retention::purge(&mut tx, scope).await?;
    tx.commit().await?;
    tracing::info!(
        user_id = actor.user.id,
        removed,
        "Processed Work cleanup completed"
    );
    Ok(StatusCode::NO_CONTENT)
}

async fn budget(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(work): Path<Uuid>,
) -> Result<Json<native_budget::Snapshot>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let scope = lock_scope(&mut tx, &actor, &[ACCESS, EDIT], &headers).await?;
    let snapshot = native_budget::inspect_visible(&mut tx, scope, work)
        .await
        .map_err(|error| map_error(error, &headers))?;
    tx.commit().await?;
    Ok(Json(snapshot))
}

async fn pause(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(work): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let mut transaction = state.pool.begin().await?;
    let scope = lock_scope(&mut transaction, &actor, &[EDIT], &headers).await?;
    native_control::hold_waiting(&mut transaction, scope, work)
        .await
        .map_err(|error| map_error(error, &headers))?;
    let work = work_projection(&mut transaction, scope, work, &headers).await?;
    transaction.commit().await?;
    Ok(Json(work))
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(work): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let mut transaction = state.pool.begin().await?;
    let scope = lock_scope(&mut transaction, &actor, &[EDIT], &headers).await?;
    if let Some(block) = native_retention::soft_delete(&mut transaction, scope, work)
        .await
        .map_err(|error| map_error(error, &headers))?
    {
        use native_retention::DeletionBlock;
        let message = match block {
            DeletionBlock::AwaitingReply => [
                "This work or a subtask is waiting for a reply. Resolve the request before deleting.",
                "Ce travail ou un sous-travail attend une réponse. Traitez la demande avant de supprimer le travail.",
                "此工作或子工作正在等待回复。请先处理请求再删除。",
            ],
            DeletionBlock::Active => [
                "This work or a subtask is still active or paused. Wait for it to finish before deleting.",
                "Ce travail ou un sous-travail est encore actif ou en pause. Attendez la fin de son exécution avant de le supprimer.",
                "此工作或子工作仍在运行或已暂停。请等待执行结束后再删除。",
            ],
            DeletionBlock::Notification => [
                "A conversation notification is pending. Retry deletion after delivery.",
                "Une notification de conversation est en attente. Réessayez la suppression après son envoi.",
                "会话通知尚未发送。请在发送后重试删除。",
            ],
            DeletionBlock::Goal => [
                "The goal still needs this result. Retry deletion after evaluation.",
                "L’objectif a encore besoin de ce résultat. Réessayez la suppression après son évaluation.",
                "目标仍需要此结果。请在评估后重试删除。",
            ],
            DeletionBlock::Retained => [
                "A retention rule prevents deletion of this work or a subtask.",
                "Une règle de conservation empêche la suppression de ce travail ou d’un sous-travail.",
                "保留规则阻止删除此工作或子工作。",
            ],
        };
        return Err(ApiError::new(StatusCode::CONFLICT, localized(&headers, message)));
    }
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn restore(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(work): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let mut transaction = state.pool.begin().await?;
    let scope = lock_scope(&mut transaction, &actor, &[EDIT], &headers).await?;
    native_retention::restore(&mut transaction, scope, work)
        .await
        .map_err(|error| map_error(error, &headers))?;
    let work = work_projection(&mut transaction, scope, work, &headers).await?;
    transaction.commit().await?;
    Ok(Json(work))
}

#[derive(Deserialize)]
struct ListQuery {
    skip: Option<i64>,
    limit: Option<i64>,
    agent_id: Option<i32>,
    goal_id: Option<Uuid>,
}

#[derive(Deserialize)]
struct ActiveQuery {
    limit: Option<i64>,
}

fn invalid_query(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid work query.",
                "Paramètres de consultation des travaux invalides.",
                "工作事项查询参数无效。",
            ],
        ),
    )
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<ListQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(page) = query.map_err(|_| invalid_query(&headers))?;
    let filters = Filters {
        skip: page.skip.unwrap_or_default(),
        limit: page.limit.unwrap_or(50),
        agent_id: page.agent_id,
        goal_id: page.goal_id,
        ..Default::default()
    };
    work_list(&state, &actor, &headers, &filters, Listing::All).await
}

async fn recent(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(filters) = query.map_err(|_| invalid_query(&headers))?;
    work_list(&state, &actor, &headers, &filters, Listing::Recent).await
}

async fn active(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<ActiveQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(page) = query.map_err(|_| invalid_query(&headers))?;
    let filters = Filters {
        limit: page.limit.unwrap_or(10),
        ..Default::default()
    };
    work_list(&state, &actor, &headers, &filters, Listing::Active).await
}

async fn work_list(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    filters: &Filters,
    listing: Listing,
) -> Result<Json<Value>, ApiError> {
    let mut transaction = state.pool.begin().await?;
    let scope = lock_scope(&mut transaction, actor, &[ACCESS, EDIT], headers).await?;
    if !filters.valid() {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                headers,
                [
                    "Invalid work pagination.",
                    "Pagination des travaux invalide.",
                    "工作事项分页无效。",
                ],
            ),
        ));
    }
    let work = native_read::list(&mut transaction, scope, filters, listing).await?;
    transaction.commit().await?;
    Ok(Json(work))
}

async fn active_agents(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<i32>>, ApiError> {
    let mut transaction = state.pool.begin().await?;
    let scope = lock_scope(&mut transaction, &actor, &[ACCESS, EDIT], &headers).await?;
    let ids = native_read::active_agents(&mut transaction, scope).await?;
    transaction.commit().await?;
    Ok(Json(ids))
}

#[derive(Deserialize)]
struct ActivityQuery {
    work_ids: Vec<Uuid>,
}

async fn activity(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(query): Json<ActivityQuery>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let mut transaction = state.pool.begin().await?;
    let scope = lock_scope(&mut transaction, &actor, &[ACCESS, EDIT], &headers).await?;
    if query.work_ids.is_empty() {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "Select at least one work item.",
                    "Sélectionnez au moins un travail.",
                    "请至少选择一个工作事项。",
                ],
            ),
        ));
    }
    let activity = native_read::activity(&mut transaction, scope, &query.work_ids).await?;
    transaction.commit().await?;
    Ok(Json(activity))
}

#[derive(Deserialize)]
struct ChildrenQuery {
    #[serde(default, deserialize_with = "native_read::query_bool")]
    summary: bool,
}

async fn costs(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(work): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let mut transaction = state.pool.begin().await?;
    let scope = lock_scope(&mut transaction, &actor, &[ACCESS, EDIT], &headers).await?;
    let report = native_cost::report(&mut transaction, scope, work)
        .await?
        .ok_or_else(|| not_found(&headers))?;
    transaction.commit().await?;
    Ok(Json(report))
}

async fn children(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(work): Path<Uuid>,
    query: Result<Query<ChildrenQuery>, QueryRejection>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let Query(query) = query.map_err(|_| invalid_query(&headers))?;
    let mut transaction = state.pool.begin().await?;
    let scope = lock_scope(&mut transaction, &actor, &[ACCESS, EDIT], &headers).await?;
    let children = native_read::children(&mut transaction, scope, work, query.summary)
        .await?
        .ok_or_else(|| not_found(&headers))?;
    transaction.commit().await?;
    Ok(Json(children))
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(body): Json<WorkCreate>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut transaction = state.pool.begin().await?;
    let scope = Scope::lock(&mut transaction, actor.user.id, actor.role_id, &[EDIT])
        .await?
        .ok_or_else(|| authorize::missing_privileges(&headers, &[EDIT]))?;
    require_editorial(&headers)?;
    if body.project_task_uri.is_some()
        && !authorize::lock_any(&mut transaction, actor.user.id, actor.role_id, &["PROJECT_EDIT"]).await?
    {
        return Err(forbidden(&headers));
    }
    let work_id = native_create::create_in(
        &mut transaction,
        body,
        actor.user.id,
        actor.role_id,
        scope.global,
        state.encryption.as_deref(),
    )
    .await
    .map_err(|error| map_error(error, &headers))?;
    let work = work_projection(&mut transaction, scope, work_id, &headers).await?;
    transaction.commit().await?;
    Ok((StatusCode::CREATED, Json(work)))
}

fn require_editorial(headers: &HeaderMap) -> Result<(), ApiError> {
    if headers
        .get("x-editorial-profile-version")
        .is_none_or(|value| value != "1")
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "Editorial HTML profile 1 is required. Reload the application and preserve your draft before retrying.",
                    "Le profil HTML éditorial 1 est requis. Rechargez l’application en conservant votre brouillon avant de réessayer.",
                    "此操作需要编辑 HTML 配置版本 1。请保留草稿，重新加载应用后再试。",
                ],
            ),
        ));
    }
    Ok(())
}

async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(work_id): Path<Uuid>,
    Json(patch): Json<native_edit::Patch>,
) -> Result<Json<Value>, ApiError> {
    let mut transaction = state.pool.begin().await?;
    let scope = lock_scope(&mut transaction, &actor, &[EDIT], &headers).await?;
    require_editorial(&headers)?;
    if patch.expected_revision < 1 {
        return Err(map_error(LaunchError::InvalidInput, &headers));
    }
    native_edit::apply(&mut transaction, scope, work_id, patch)
        .await
        .map_err(|error| map_error(error, &headers))?;
    let work = work_projection(&mut transaction, scope, work_id, &headers).await?;
    transaction.commit().await?;
    Ok(Json(work))
}

async fn run(
    State(state): State<AppState>,
    actor: Actor,
    Path(work_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[EDIT]).await?;
    native_text::launch(
        &state.pool,
        work_id,
        actor.user.id,
        actor.role_id,
        state.encryption.as_deref(),
    )
    .await
    .map_err(|error| map_error(error, &headers))?;
    work_response(&state, &actor, work_id, &[EDIT], &headers).await
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    Path(work_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    work_response(&state, &actor, work_id, &[ACCESS, EDIT], &headers).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkCommand {
    expected_revision: i32,
}

async fn retry(
    State(state): State<AppState>,
    actor: Actor,
    Path(work_id): Path<Uuid>,
    headers: HeaderMap,
    Json(command): Json<WorkCommand>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let scope = lock_scope(&mut tx, &actor, &[EDIT], &headers).await?;
    if command.expected_revision < 1 {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "The expected work revision must be positive.",
                    "La révision attendue du travail doit être positive.",
                    "预期的工作事项版本必须为正数。",
                ],
            ),
        ));
    }
    let retry_error = |error| match error {
        LaunchError::Unsupported => ApiError::new(
            StatusCode::CONFLICT,
            localized(
                &headers,
                [
                    "No safe restart point is available for this attempt. Check the last error and tool calls in the work details.",
                    "Aucun point de reprise sûr pour cette tentative. Consultez la dernière erreur et les appels d’outils dans la fiche du travail.",
                    "本次尝试没有可安全恢复的节点。请在工作事项详情中查看上次错误和工具调用。",
                ],
            ),
        ),
        LaunchError::Conflict => ApiError::new(
            StatusCode::CONFLICT,
            localized(
                &headers,
                [
                    "The work state or revision has changed. Refresh the work details before retrying.",
                    "L’état ou la révision du travail a changé. Actualisez la fiche avant de réessayer.",
                    "工作事项的状态或版本已更改。请刷新详情后再重试。",
                ],
            ),
        ),
        other => map_error(other, &headers),
    };
    if !super::native_plan::retry::enqueue(
        &crate::app::llm::store::InferenceStore::new(state.pool.clone()),
        &mut tx,
        scope,
        work_id,
        command.expected_revision,
    )
    .await
    .map_err(retry_error)?
        && !native_text::retry_external(
            &mut tx,
            &crate::app::llm::store::InferenceStore::new(state.pool.clone()),
            scope,
            actor.role_id,
            work_id,
            command.expected_revision,
            state.encryption.as_deref(),
        )
        .await
        .map_err(retry_error)?
    {
        native_text::retry::manual(
            &state.pool,
            &mut tx,
            scope,
            actor.role_id,
            work_id,
            command.expected_revision,
            state.encryption.as_deref(),
        )
        .await
        .map_err(retry_error)?;
    }
    let work = work_projection(&mut tx, scope, work_id, &headers).await?;
    crate::core::websocket::notify(&mut tx, "task.update", None, json!({"id":work_id})).await?;
    tx.commit().await?;
    Ok(Json(work))
}

async fn cancel(
    State(state): State<AppState>,
    actor: Actor,
    Path(work_id): Path<Uuid>,
    headers: HeaderMap,
    Json(command): Json<WorkCommand>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[EDIT]).await?;
    if command.expected_revision < 1 {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "The expected work revision must be positive.",
                    "La révision attendue du travail doit être positive.",
                    "预期的工作事项版本必须为正数。",
                ],
            ),
        ));
    }
    let message = localized(
        &headers,
        [
            "Work cancelled by the user.",
            "Travail annulé par l’utilisateur.",
            "工作事项已由用户取消。",
        ],
    );
    native_control::cancel(
        &state.pool,
        work_id,
        actor.user.id,
        actor.role_id,
        command.expected_revision,
        message,
    )
    .await
    .map_err(|error| map_error(error, &headers))?;
    work_response(&state, &actor, work_id, &[EDIT], &headers).await
}

async fn force_terminate(
    State(state): State<AppState>,
    actor: Actor,
    Path(work_id): Path<Uuid>,
    headers: HeaderMap,
    Json(command): Json<WorkCommand>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let scope = lock_scope(&mut tx, &actor, &[EDIT], &headers).await?;
    if command.expected_revision < 1 {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "The expected work revision must be positive.",
                    "La révision attendue du travail doit être positive.",
                    "预期的工作事项版本必须为正数。",
                ],
            ),
        ));
    }
    // Validate the request shape, but an older view must never veto an emergency stop.
    native_control::stop_and_notify(&state.pool, tx, scope, work_id, None, stop_reason(&headers))
        .await
        .map_err(|error| map_error(error, &headers))?;
    // Rendering or a follow-up failure must never roll back the committed stop.
    work_response(&state, &actor, work_id, &[EDIT], &headers).await
}

/// The Harness dialog targets the roots observed as paused. Recheck each
/// root under its own row lock so a concurrent resume or reassignment wins.
pub(crate) async fn terminate_paused(
    state: &AppState,
    actor: &Actor,
    agent_id: i32,
    observed: &native_read::HarnessBlockers,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    for work_id in observed.paused_ids() {
        let mut tx = state.pool.begin().await?;
        // The blocker inspection may have waited while a credential was
        // revoked. Allow the approval scheduler to check the same manager
        // while it holds this Work row.
        actor.lock_shared_identity(&mut tx, headers).await?;
        let scope = lock_scope(&mut tx, actor, &[EDIT], headers).await?;
        native_control::stop_and_notify(
            &state.pool, tx, scope, work_id, Some(agent_id), stop_reason(headers),
        )
        .await
        .map_err(|error| map_error(error, headers))?;
    }
    Ok(())
}

fn stop_reason(headers: &HeaderMap) -> &'static str {
    localized(
        headers,
        [
            "Work force-terminated by a user.",
            "Travail terminé de force par un utilisateur.",
            "工作事项已由用户强制终止。",
        ],
    )
}

async fn work_response(
    state: &AppState,
    actor: &Actor,
    work_id: Uuid,
    privileges: &[&str],
    headers: &HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let mut transaction = state.pool.begin().await?;
    let scope = Scope::lock(&mut transaction, actor.user.id, actor.role_id, privileges)
        .await?
        .ok_or_else(|| authorize::missing_privileges(headers, privileges))?;
    let work = work_projection(&mut transaction, scope, work_id, headers).await?;
    transaction.commit().await?;
    Ok(Json(work))
}

async fn lock_scope(
    transaction: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    privileges: &[&str],
    headers: &HeaderMap,
) -> Result<Scope, ApiError> {
    Scope::lock(transaction, actor.user.id, actor.role_id, privileges)
        .await?
        .ok_or_else(|| forbidden(headers))
}

async fn work_projection(
    transaction: &mut Transaction<'_, Postgres>,
    scope: Scope,
    work_id: Uuid,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    native_read::by_id(transaction, scope, work_id)
        .await?
        .ok_or_else(|| not_found(headers))
}

pub(crate) fn map_error(error: LaunchError, headers: &HeaderMap) -> ApiError {
    match error {
        LaunchError::InvalidInput => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                headers,
                [
                    "The work label, objective or requested reasoning effort is invalid.",
                    "Le libellé, l’objectif ou l’effort de raisonnement du travail est invalide.",
                    "工作事项标签、目标或所选推理强度无效。",
                ],
            ),
        ),
        LaunchError::Forbidden | LaunchError::Inference(InferenceError::Forbidden) => forbidden(headers),
        LaunchError::NotFound => not_found(headers),
        LaunchError::Conflict => ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "The work state or revision conflicts with this command.",
                    "L’état ou la révision du travail est incompatible avec cette commande.",
                    "工作事项状态或版本与此命令冲突。",
                ],
            ),
        ),
        LaunchError::Unsupported => ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "This work requires an execution mode unavailable in Rust.",
                    "Ce travail requiert un mode d’exécution indisponible dans Rust.",
                    "Rust 后端尚不支持此工作事项执行模式。",
                ],
            ),
        ),
        LaunchError::Inference(InferenceError::MissingModel(setting)) => {
            ApiError::new(StatusCode::CONFLICT, localized(headers, setting.messages()))
                .with_code("work_model_unconfigured")
        }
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
                    "The work model or execution mode is unavailable.",
                    "Le modèle ou le mode d’exécution du travail est indisponible.",
                    "工作事项模型或执行模式不可用。",
                ],
            ),
        ),
        LaunchError::Inference(error) => {
            tracing::warn!(%error, "Could not admit native text Work");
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
                "Work access denied.",
                "Accès au travail refusé.",
                "无权访问工作事项。",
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
                "Work not found.",
                "Travail introuvable.",
                "未找到工作事项。",
            ],
        ),
    )
}

async fn recover_call(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(work): Path<Uuid>,
    Json(command): Json<super::native_recovery::Command>,
) -> Result<Json<super::native_recovery::Control>, ApiError> {
    use super::native_recovery::{self, Conflict};
    let mut transaction = state.pool.begin().await?;
    let scope = lock_scope(&mut transaction, &actor, &[EDIT], &headers).await?;
    let control=native_recovery::request(&mut transaction,scope,work,command).await.map_err(|error|match error {
        Conflict::Missing=>not_found(&headers),
        Conflict::Database(error)=>ApiError::from(error),
        Conflict::Unavailable=>ApiError::new(StatusCode::CONFLICT,localized(&headers,[
            "There is no active internal model run to interrupt on this work item.",
            "Ce travail n’a pas d’exécution interne active à interrompre.",
            "此工作事项没有可中断的内部模型调用。",
        ])),
        Conflict::Stale=>ApiError::new(StatusCode::CONFLICT,localized(&headers,[
            "The run or recovery request has changed. Refresh its activity before retrying.",
            "L’exécution ou la demande de reprise a changé. Actualise son activité avant de réessayer.",
            "运行或恢复请求已经变更。请刷新活动后再试。",
        ])),
    })?;
    transaction.commit().await?;
    Ok(Json(control))
}
