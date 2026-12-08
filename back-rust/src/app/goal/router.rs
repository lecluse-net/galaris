use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
};
use serde::Deserialize;
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{
    agenda, categories, commands, cycles,
    manual_run::{EDIT, MANAGE_ALL},
    read, referrers,
};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

const READ: &[&str] = &["GOAL_ACCESS", "GOAL_EDIT"];

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/goals", post(create_goal))
        .route("/api/goals/agenda", get(read_agenda))
        .route("/api/goals/referrers/messenger", get(list_referrers))
        .route(
            "/api/goals/categories",
            get(list_categories).post(create_category),
        )
        .route(
            "/api/goals/categories/{id}",
            put(rename_category).delete(delete_category),
        )
        .route("/api/goals/{id}", get(read_goal))
        .route("/api/goals/{id}/pause", post(pause_goal))
        .route("/api/goals/{id}/resume", post(resume_goal))
        .route("/api/goals/{id}/run-now", post(queue_goal_run))
        .route("/api/goals/{id}/cycles", get(list_cycles))
}

async fn transaction(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
    consistent_read: bool,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    authorize::require_any(&state.pool, actor, headers, privileges).await?;
    let mut db = state.pool.begin().await?;
    if consistent_read {
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *db)
            .await?;
    }
    if !authorize::lock_any(&mut db, actor.user.id, actor.role_id, privileges).await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Goal access denied"));
    }
    Ok(db)
}

#[derive(Deserialize)]
struct ReferrerQuery {
    agent_id: i32,
    #[serde(default)]
    q: String,
}

async fn list_referrers(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<ReferrerQuery>,
) -> Result<Json<Vec<referrers::ReferrerOption>>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, EDIT, true).await?;
    if query.agent_id < 1 || query.q.chars().count() > 200 || query.q.contains('\0') {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Goal referrer query",
        ));
    }
    let global = authorize::check_any_in(&mut *db, &actor, MANAGE_ALL).await?;
    commands::lock_managed_agent(&mut db, query.agent_id, actor.user.id, global).await?;
    let options = referrers::list(&mut db, query.agent_id, actor.user.id, &query.q).await?;
    db.commit().await?;
    Ok(Json(options))
}

async fn read_goal(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(goal): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, READ, true).await?;
    let global = authorize::check_any_in(&mut *db, &actor, MANAGE_ALL).await?;
    let row = read::detail(&mut db, goal, actor.user.id, global)
        .await?
        .ok_or_else(commands::missing)?;
    db.commit().await?;
    Ok(Json(row))
}

async fn read_agenda(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<agenda::Query>,
) -> Result<Json<Value>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, READ, true).await?;
    if !query.valid() {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Goal agenda range",
        ));
    }
    let global = authorize::lock_any(&mut db, actor.user.id, actor.role_id, MANAGE_ALL).await?;
    commands::lock_managed_agent(&mut db, query.agent_id, actor.user.id, global).await?;
    let result = agenda::view(&mut db, query, actor.user.id, global).await?;
    db.commit().await?;
    Ok(Json(result))
}

async fn create_goal(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(input): Json<commands::NewGoal>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut db = transaction(&state, &actor, &headers, EDIT, false).await?;
    if headers
        .get("x-editorial-profile-version")
        .is_none_or(|value| value != "1")
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Editorial HTML profile 1 is required.",
        ));
    }
    let global = authorize::lock_any(&mut db, actor.user.id, actor.role_id, MANAGE_ALL).await?;
    let goal = commands::create(&mut db, &actor, global, input).await?;
    let row = read::detail(&mut db, goal, actor.user.id, global)
        .await?
        .ok_or_else(ApiError::internal)?;
    db.commit().await?;
    Ok((StatusCode::CREATED, Json(row)))
}

async fn resume_goal(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(goal): Path<Uuid>,
    Json(input): Json<commands::Revision>,
) -> Result<Json<Value>, ApiError> {
    apply_command(state, actor, headers, goal, input, commands::Action::Resume).await
}

async fn pause_goal(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(goal): Path<Uuid>,
    Json(input): Json<commands::Revision>,
) -> Result<Json<Value>, ApiError> {
    apply_command(state, actor, headers, goal, input, commands::Action::Pause).await
}

async fn queue_goal_run(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(goal): Path<Uuid>,
    Json(input): Json<commands::Revision>,
) -> Result<Json<Value>, ApiError> {
    apply_command(state, actor, headers, goal, input, commands::Action::RunNow).await
}

async fn apply_command(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    goal: Uuid,
    input: commands::Revision,
    action: commands::Action,
) -> Result<Json<Value>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, EDIT, false).await?;
    let global = authorize::lock_any(&mut db, actor.user.id, actor.role_id, MANAGE_ALL).await?;
    commands::apply(
        &mut db,
        &actor,
        global,
        goal,
        input.expected_revision,
        action,
    )
    .await?;
    let row = read::detail(&mut db, goal, actor.user.id, global)
        .await?
        .ok_or_else(commands::missing)?;
    db.commit().await?;
    Ok(Json(row))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CategoryWrite {
    label: String,
}

fn category_label(payload: &CategoryWrite) -> Result<&str, ApiError> {
    let label = payload.label.trim();
    if label.is_empty() || label.chars().count() > 200 || label.contains('\0') {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "A Goal category label must contain 1 to 200 characters.",
        ));
    }
    Ok(label)
}

fn missing_category() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Goal category not found")
}

async fn list_categories(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<categories::Category>>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, READ, true).await?;
    let rows = categories::list(&mut db, actor.user.id).await?;
    db.commit().await?;
    Ok(Json(rows))
}

async fn create_category(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(payload): Json<CategoryWrite>,
) -> Result<(StatusCode, Json<categories::Category>), ApiError> {
    let mut db = transaction(&state, &actor, &headers, EDIT, false).await?;
    let category = categories::create(&mut db, actor.user.id, category_label(&payload)?).await?;
    db.commit().await?;
    Ok((StatusCode::CREATED, Json(category)))
}

async fn rename_category(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(payload): Json<CategoryWrite>,
) -> Result<Json<categories::Category>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, EDIT, false).await?;
    let category = categories::rename(&mut db, actor.user.id, id, category_label(&payload)?)
        .await?
        .ok_or_else(missing_category)?;
    db.commit().await?;
    Ok(Json(category))
}

async fn delete_category(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let mut db = transaction(&state, &actor, &headers, EDIT, false).await?;
    if !categories::delete(&mut db, actor.user.id, id).await? {
        return Err(missing_category());
    }
    db.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(default)]
struct CycleQuery {
    page: i64,
    page_size: i64,
}

impl Default for CycleQuery {
    fn default() -> Self {
        Self {
            page: 1,
            page_size: 50,
        }
    }
}

impl CycleQuery {
    fn offset(&self) -> Result<i64, ApiError> {
        if self.page > 0
            && (1..=500).contains(&self.page_size)
            && let Some(offset) = (self.page - 1).checked_mul(self.page_size)
        {
            return Ok(offset);
        }
        Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Goal cycle pagination",
        ))
    }
}

async fn list_cycles(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(goal): Path<Uuid>,
    Query(query): Query<CycleQuery>,
) -> Result<Json<cycles::CyclePage>, ApiError> {
    let offset = query.offset()?;
    let mut db = transaction(&state, &actor, &headers, READ, true).await?;
    let global = authorize::check_any_in(&mut *db, &actor, MANAGE_ALL).await?;
    let rows = cycles::list(
        &mut db,
        goal,
        actor.user.id,
        global,
        query.page,
        query.page_size,
        offset,
    )
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Goal not found"))?;
    db.commit().await?;
    Ok(Json(rows))
}

#[cfg(test)]
pub(super) mod tests;
