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
const MANAGE_ALL: &str = "AGENT_MANAGE_ALL";

mod coexist;

fn management_routes() -> Router<AppState> {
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
}

/// Keep command delivery with the scheduler that owns the existing Work lease.
pub(crate) fn coexist_routes() -> Router<AppState> {
    management_routes()
        .route("/api/work/{work_id}", put(update).delete(coexist::remove))
        .route("/api/work", post(create_draft))
        .route("/api/work/activity", post(activity))
        .route("/api/work/{work_id}/retry", post(coexist::retry))
        .route("/api/work/{work_id}/cancel", post(coexist::cancel))
        .route(
            "/api/work/{work_id}/force-terminate",
            post(force_terminate::<true>),
        )
        .route(
            "/api/work/{work_id}/recover-call",
            post(recover_call::<true>),
        )
        .route("/api/work/{work_id}/pause", post(coexist::pause))
        .route("/api/work/{work_id}/resume", post(coexist::resume))
        .route("/api/work/{work_id}/run", post(coexist::run))
}

pub(crate) fn routes() -> Router<AppState> {
    management_routes()
        .route("/api/work", post(create))
        .route("/api/work/activity", post(activity))
        .route("/api/work/{work_id}", put(update).delete(remove))
        .route("/api/work/{work_id}/run", post(run))
        .route("/api/work/{work_id}/pause", post(pause))
        .route("/api/work/{work_id}/resume", post(run))
        .route("/api/work/{work_id}/retry", post(retry))
        .route(
            "/api/work/{work_id}/recover-call",
            post(recover_call::<false>),
        )
        .route("/api/work/{work_id}/cancel", post(cancel))
        .route(
            "/api/work/{work_id}/force-terminate",
            post(force_terminate::<false>),
        )
}

async fn cleanup(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pool.begin().await?;
    let global = lock_scope(&mut tx, &actor, &["WORK_PURGE"], &headers).await?;
    let removed = native_retention::purge(
        &mut tx,
        Scope {
            user: actor.user.id,
            global,
        },
    )
    .await?;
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
    let global = lock_scope(&mut tx, &actor, &[ACCESS, EDIT], &headers).await?;
    let visible: Option<Uuid> = sqlx::query_scalar(
        "SELECT w.id FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND w.deleted_at IS NULL AND (a.user_id=$2 OR $3) FOR SHARE OF w,a",
    ).bind(work).bind(actor.user.id).bind(global).fetch_optional(&mut *tx).await?;
    if visible.is_none() {
        return Err(not_found(&headers));
    }
    let snapshot = native_budget::inspect(&mut tx, work)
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
    let global = lock_scope(&mut transaction, &actor, &[EDIT], &headers).await?;
    let scope = Scope {
        user: actor.user.id,
        global,
    };
    native_control::hold_waiting(&mut transaction, scope, work)
        .await
        .map_err(|error| map_error(error, &headers))?;
    let work = native_read::by_id(&mut transaction, scope, work)
        .await?
        .ok_or_else(|| not_found(&headers))?;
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
    let global = lock_scope(&mut transaction, &actor, &[EDIT], &headers).await?;
    native_retention::soft_delete(
        &mut transaction,
        Scope {
            user: actor.user.id,
            global,
        },
        work,
    )
    .await
    .map_err(|error| map_error(error, &headers))?;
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
    let global = lock_scope(&mut transaction, &actor, &[EDIT], &headers).await?;
    let scope = Scope {
        user: actor.user.id,
        global,
    };
    native_retention::restore(&mut transaction, scope, work)
        .await
        .map_err(|error| map_error(error, &headers))?;
    let work = native_read::by_id(&mut transaction, scope, work)
        .await?
        .ok_or_else(|| not_found(&headers))?;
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
    let global = lock_scope(&mut transaction, actor, &[ACCESS, EDIT], headers).await?;
    if !filters.valid() || (matches!(listing, Listing::Active) && filters.limit > 50) {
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
    let scope = Scope {
        user: actor.user.id,
        global,
    };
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
    let global = lock_scope(&mut transaction, &actor, &[ACCESS, EDIT], &headers).await?;
    let scope = Scope {
        user: actor.user.id,
        global,
    };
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
    let global = lock_scope(&mut transaction, &actor, &[ACCESS, EDIT], &headers).await?;
    if !(1..=50).contains(&query.work_ids.len()) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "Select between 1 and 50 work items.",
                    "Sélectionnez entre 1 et 50 travaux.",
                    "请选择 1 到 50 个工作事项。",
                ],
            ),
        ));
    }
    let scope = Scope {
        user: actor.user.id,
        global,
    };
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
    let global = lock_scope(&mut transaction, &actor, &[ACCESS, EDIT], &headers).await?;
    let scope = Scope {
        user: actor.user.id,
        global,
    };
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
    let global = lock_scope(&mut transaction, &actor, &[ACCESS, EDIT], &headers).await?;
    let scope = Scope {
        user: actor.user.id,
        global,
    };
    let children = native_read::children(&mut transaction, scope, work, query.summary)
        .await?
        .ok_or_else(|| not_found(&headers))?;
    transaction.commit().await?;
    Ok(Json(children))
}

async fn create_draft(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(body): Json<native_create::Draft>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut tx = state.pool.begin().await?;
    let global = lock_scope(&mut tx, &actor, &[EDIT], &headers).await?;
    require_editorial(&headers)?;
    if body.project_task_uri.is_some() {
        lock_scope(&mut tx, &actor, &["PROJECT_EDIT"], &headers).await?;
    }
    let id = native_create::admit_draft(&mut tx, actor.user.id, global, body)
        .await
        .map_err(|error| map_error(error, &headers))?;
    native_text::initial::remember(&mut tx, id, actor.user.id, actor.role_id, state.encryption.as_deref()).await?;
    let work = work_projection(&mut tx, actor.user.id, global, id, &headers).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(work)))
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(body): Json<WorkCreate>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[EDIT]).await?;
    require_editorial(&headers)?;
    let mut transaction = state.pool.begin().await?;
    let manage_all = lock_scope(&mut transaction, &actor, &[EDIT], &headers).await?;
    if body.project_task_uri.is_some() {
        lock_scope(&mut transaction, &actor, &["PROJECT_EDIT"], &headers).await?;
    }
    let work_id = native_create::create_in(
        &mut transaction,
        body,
        actor.user.id,
        actor.role_id,
        manage_all,
        state.encryption.as_deref(),
    )
    .await
    .map_err(|error| map_error(error, &headers))?;
    let work = work_projection(
        &mut transaction,
        actor.user.id,
        manage_all,
        work_id,
        &headers,
    )
    .await?;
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
    let global = lock_scope(&mut transaction, &actor, &[EDIT], &headers).await?;
    require_editorial(&headers)?;
    if patch.expected_revision < 1 {
        return Err(map_error(LaunchError::InvalidInput, &headers));
    }
    let scope = Scope {
        user: actor.user.id,
        global,
    };
    native_edit::apply(&mut transaction, scope, work_id, patch)
        .await
        .map_err(|error| map_error(error, &headers))?;
    let work = work_projection(&mut transaction, actor.user.id, global, work_id, &headers).await?;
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
    authorize::require_any(&state.pool, &actor, &headers, &[ACCESS, EDIT]).await?;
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
    let global = lock_scope(&mut tx, &actor, &[EDIT], &headers).await?;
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
    let scope = Scope {
        user: actor.user.id,
        global,
    };
    if !super::native_plan::retry::enqueue(
        &crate::app::llm::store::InferenceStore::new(state.pool.clone()),
        &mut tx,
        scope,
        work_id,
        command.expected_revision,
    )
    .await
    .map_err(|error| map_error(error, &headers))?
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
        .map_err(|error| map_error(error, &headers))?
    {
        native_text::retry::enqueue(&mut tx, scope, work_id, command.expected_revision)
            .await
            .map_err(|error| map_error(error, &headers))?;
    }
    let work = native_read::by_id(&mut tx, scope, work_id)
        .await?
        .ok_or_else(|| not_found(&headers))?;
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

async fn force_terminate<const COEXIST: bool>(
    State(state): State<AppState>,
    actor: Actor,
    Path(work_id): Path<Uuid>,
    headers: HeaderMap,
    Json(command): Json<WorkCommand>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let global = lock_scope(&mut tx, &actor, &[EDIT], &headers).await?;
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
    let scope = Scope {
        user: actor.user.id,
        global,
    };
    stop_and_notify(&state, tx, scope, work_id, &headers, COEXIST).await?;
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
        if actor.web_session {
            actor.lock_web_session(&mut tx, headers).await?;
        }
        let global = lock_scope(&mut tx, actor, &[EDIT], headers).await?;
        let paused = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM public.work WHERE id=$1 AND agent_id=$2 AND parent_id IS NULL
             AND paused AND deleted_at IS NULL AND status NOT IN ('SUCCESS','ERROR')
             FOR NO KEY UPDATE",
        )
        .bind(work_id)
        .bind(agent_id)
        .fetch_optional(&mut *tx)
        .await?;
        if paused.is_none() {
            tx.rollback().await?;
            continue;
        }
        let scope = Scope {
            user: actor.user.id,
            global,
        };
        stop_and_notify(state, tx, scope, work_id, headers, false).await?;
    }
    Ok(())
}

async fn stop_and_notify(
    state: &AppState,
    mut tx: Transaction<'_, Postgres>,
    scope: Scope,
    work_id: Uuid,
    headers: &HeaderMap,
    coexist: bool,
) -> Result<(), ApiError> {
    let reason = localized(
        headers,
        [
            "Work force-terminated by a user.",
            "Travail terminé de force par un utilisateur.",
            "工作事项已由用户强制终止。",
        ],
    );
    let active = if coexist {
        Some(
            coexist::lock_status(&mut tx, scope, work_id, headers)
                .await?
                .0,
        )
    } else {
        None
    };
    let changed = native_control::force_terminate(&mut tx, scope, work_id, reason)
        .await
        .map_err(|error| map_error(error, headers))?;
    let (revision, stopped_at, linked_goal, child): (i32, chrono::DateTime<chrono::Utc>, Option<Uuid>,bool) =
        sqlx::query_as("SELECT revision, clock_timestamp(), goal_id, parent_id IS NOT NULL FROM public.work WHERE id=$1")
            .bind(work_id)
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    // Goal takes Goal -> cycle -> Work locks, so the stop transaction must be
    // completed first. A repeated stop may repair a previously failed follow-up.
    let goal_id = match tokio::time::timeout(
        std::time::Duration::from_secs(5),
        crate::app::goal::close_cycle_after_forced_work(&state.pool, work_id, revision, stopped_at),
    )
    .await
    {
        Ok(Ok(goal_id)) => goal_id,
        Ok(Err(error)) => {
            let sqlstate = error.as_database_error().and_then(|cause| cause.code());
            tracing::warn!(%work_id, sqlstate = sqlstate.as_deref().unwrap_or("unavailable"),
                "Work force termination committed, Goal cycle follow-up failed");
            None
        }
        Err(_) => {
            tracing::warn!(%work_id, "Work force termination committed, Goal cycle follow-up timed out");
            None
        }
    };
    if child && !coexist {
        match tokio::time::timeout(
            std::time::Duration::from_secs(3),
            super::collaboration::apply_terminal(&state.pool, work_id, revision),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(%work_id, sqlstate=?error.as_database_error().and_then(|e|e.code()),"Work stop committed, collaboration follow-up failed")
            }
            Err(_) => {
                tracing::warn!(%work_id,"Work stop committed, collaboration follow-up timed out")
            }
        }
    }
    if changed || goal_id.is_some() {
        let notification = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            let mut connection = state.pool.acquire().await?;
            if coexist {
                if active == Some(true) {
                    let current: Option<i32> = sqlx::query_scalar(
                        "SELECT revision FROM public.work WHERE id=$1 AND status='ERROR'
                         AND lease_token IS NULL AND deleted_at IS NULL
                         AND (revision=$2 OR ($3 AND revision=$2+1))",
                    )
                    .bind(work_id)
                    .bind(revision)
                    .bind(goal_id.is_some())
                    .fetch_optional(&mut *connection)
                    .await?;
                    if let Some(current) = current {
                        crate::core::websocket::notify(
                            &mut connection,
                            "task.terminal",
                            None,
                            json!({"id":work_id,"revision":current}),
                        )
                        .await?;
                    }
                }
                return crate::core::websocket::notify(
                    &mut connection,
                    "task.update",
                    None,
                    json!({"id":work_id}),
                )
                .await;
            }
            crate::core::websocket::notify(
                &mut connection,
                "task.update",
                None,
                json!({"id":work_id,"goal_id":goal_id.or(linked_goal)}),
            )
            .await
        })
        .await;
        if !matches!(notification, Ok(Ok(()))) {
            tracing::warn!(%work_id, "Work force termination committed, notification failed");
        }
    }
    Ok(())
}

async fn work_response(
    state: &AppState,
    actor: &Actor,
    work_id: Uuid,
    privileges: &[&str],
    headers: &HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let mut transaction = state.pool.begin().await?;
    let manage_all = lock_scope(&mut transaction, actor, privileges, headers).await?;
    let work = work_projection(
        &mut transaction,
        actor.user.id,
        manage_all,
        work_id,
        headers,
    )
    .await?;
    transaction.commit().await?;
    Ok(Json(work))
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

async fn work_projection(
    transaction: &mut Transaction<'_, Postgres>,
    user_id: i32,
    manage_all: bool,
    work_id: Uuid,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    native_read::by_id(
        transaction,
        Scope {
            user: user_id,
            global: manage_all,
        },
        work_id,
    )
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

async fn recover_call<const COEXIST: bool>(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(work): Path<Uuid>,
    Json(command): Json<super::native_recovery::Command>,
) -> Result<Json<super::native_recovery::Control>, ApiError> {
    use super::native_recovery::{self, Conflict};
    let mut transaction = state.pool.begin().await?;
    let global = lock_scope(&mut transaction, &actor, &[EDIT], &headers).await?;
    let scope = Scope {
        user: actor.user.id,
        global,
    };
    let control=native_recovery::request(&mut transaction,scope,work,command,COEXIST).await.map_err(|error|match error {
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
