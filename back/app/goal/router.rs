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
    read, referrers, windows,
};
use crate::core::{
    authorize,
    events::{self, Fact},
    http::{ApiError, AppState},
    user::Actor,
};

const READ: &[&str] = &["GOAL_ACCESS", "GOAL_EDIT"];

pub(crate) const EVENTS: crate::core::websocket::EventPolicy =
    crate::core::websocket::EventPolicy {
        subject: "goal",
        privileges: READ,
        allow: update_event,
        explicit_subscription: &[],
    };

fn update_event<'a>(
    pool: &'a sqlx::PgPool,
    actor: &'a Actor,
    action: &'a str,
    _resource: Option<&'a str>,
    notice: &'a Value,
) -> futures_util::future::BoxFuture<'a, Result<Option<Value>, sqlx::Error>> {
    Box::pin(async move {
        if !matches!(action, "update" | "delete") {
            return Ok(None);
        }
        let Some(id) = notice["id"].as_str().and_then(|id| id.parse().ok()) else {
            return Ok(None);
        };
        // Never forward the sender's snapshot or a personal classification.
        // The current agent and referrer must both be in the recipient's scope.
        let mut db = pool.acquire().await?;
        let global = authorize::check_any_in(&mut *db, actor, MANAGE_ALL).await?;
        if action == "delete" {
            return read::deleted_event(&mut db, id, actor.user.id, global).await;
        }
        let mut current = read::projected_detail(&mut db, id, actor.user.id, global).await?;
        if let Some(fields) = current.as_mut().and_then(Value::as_object_mut) {
            fields.remove("category_id");
        }
        Ok(current)
    })
}

fn common_routes() -> Router<AppState> {
    Router::new()
        .route("/api/goals/agenda", get(read_agenda))
        .route("/api/goals/runtime-status", get(runtime_status))
        .route(
            "/api/goals/settings",
            get(read_settings).patch(write_settings),
        )
        .route("/api/goals/tree", get(read_tree))
        .route(
            "/api/goals/categories",
            get(list_categories).post(create_category),
        )
        .route(
            "/api/goals/categories/{id}",
            put(rename_category).delete(delete_category),
        )
        .route("/api/goals/{id}/cycles", get(list_cycles))
        .route("/api/goals", get(list_goals))
        .route("/api/goals/process-options", get(process_options))
        .route("/api/goals/{id}", get(read_goal).delete(delete_goal))
        .route("/api/goals/{id}/pause", post(pause_goal))
        .route("/api/goals/{id}/complete", post(complete_goal))
}

pub(crate) fn coexist_routes() -> Router<AppState> {
    common_routes()
        .route("/api/goals", post(create_shared))
        .route("/api/goals/referrers/messenger", get(shared_referrers))
        .route("/api/goals/{id}", put(update_goal::<false>))
        .route("/api/goals/{id}/resume", post(resume_shared))
        .route("/api/goals/{id}/run-now", post(run_shared))
}

pub(crate) fn routes() -> Router<AppState> {
    common_routes()
        .route("/api/goals", post(create_goal))
        .route("/api/goals/{id}", put(update_goal::<true>))
        .route("/api/goals/referrers/messenger", get(list_referrers))
        .route("/api/goals/{id}/resume", post(resume_goal))
        .route("/api/goals/{id}/run-now", post(queue_goal_run))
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
    let row = read::projected_detail(&mut db, goal, actor.user.id, global)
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
    let row = read::projected_detail(&mut db, goal, actor.user.id, global)
        .await?
        .ok_or_else(ApiError::internal)?;
    crate::core::events::Fact::GoalCreated.commit(db).await?;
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

async fn complete_goal(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(goal): Path<Uuid>,
    Json(input): Json<commands::Revision>,
) -> Result<Json<Value>, ApiError> {
    apply_command(
        state,
        actor,
        headers,
        goal,
        input,
        commands::Action::Complete,
    )
    .await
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
    let facts = commands::apply(
        &mut db,
        &actor,
        global,
        goal,
        input.expected_revision,
        action,
    )
    .await?;
    finish_native_update(db, &actor, global, goal, facts).await
}

async fn finish_native_update(
    mut db: Transaction<'static, Postgres>,
    actor: &Actor,
    global: bool,
    goal: Uuid,
    facts: Vec<Fact>,
) -> Result<Json<Value>, ApiError> {
    let row = read::projected_detail(&mut db, goal, actor.user.id, global)
        .await?
        .ok_or_else(commands::missing)?;
    crate::core::websocket::notify(&mut db, "goal.update", None, serde_json::json!({"id":goal}))
        .await?;
    events::commit(db, facts).await?;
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
    crate::core::events::Fact::GoalCategoryCreated.commit(db).await?;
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
    crate::core::events::Fact::GoalCategoryUpdated.commit(db).await?;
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
    crate::core::events::Fact::GoalCategoryDeleted.commit(db).await?;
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

async fn runtime_status(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, READ, true).await?;
    let config = windows::settings(&mut db).await?;
    db.commit().await?;
    Ok(Json(config.status(
        false,
        chrono::Utc::now(),
        super::retrospective::timezone(),
    )))
}

async fn read_settings(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let privileges = &["GOAL_CONFIG_ACCESS", "GOAL_CONFIG_EDIT"];
    let mut db = transaction(&state, &actor, &headers, privileges, true).await?;
    let config = windows::settings(&mut db).await?;
    db.commit().await?;
    Ok(Json(config.status(
        true,
        chrono::Utc::now(),
        super::retrospective::timezone(),
    )))
}

async fn read_tree(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, READ, true).await?;
    let global = authorize::check_any_in(&mut *db, &actor, MANAGE_ALL).await?;
    let config = windows::settings(&mut db).await?;
    let tree = read::tree(&mut db, actor.user.id, global, &config).await?;
    db.commit().await?;
    Ok(Json(tree))
}

async fn list_goals(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<read::Filters>,
) -> Result<Json<Value>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, READ, true).await?;
    let global = authorize::check_any_in(&mut *db, &actor, MANAGE_ALL).await?;
    let page = read::page(&mut db, actor.user.id, global, query).await?;
    db.commit().await?;
    Ok(Json(page))
}

#[derive(Deserialize)]
struct ProcessQuery {
    agent_id: i32,
}

async fn process_options(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<ProcessQuery>,
) -> Result<Json<Vec<crate::app::process::scheduled_definition::OptionView>>, ApiError> {
    if query.agent_id < 1 {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid agent",
        ));
    }
    let mut db = transaction(&state, &actor, &headers, EDIT, true).await?;
    let global = authorize::check_any_in(&mut *db, &actor, MANAGE_ALL).await?;
    commands::lock_managed_agent(&mut db, query.agent_id, actor.user.id, global).await?;
    if !authorize::lock_any(
        &mut db,
        actor.user.id,
        actor.role_id,
        &["PROCESS_LAUNCH", "PROCESS_ADMIN"],
    )
    .await?
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Process launch privilege required",
        ));
    }
    let rows =
        crate::app::process::scheduled_definition::options(&mut db, query.agent_id, None).await?;
    db.commit().await?;
    Ok(Json(rows))
}

async fn delete_goal(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(goal): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let mut db = transaction(&state, &actor, &headers, EDIT, false).await?;
    let global = authorize::lock_any(&mut db, actor.user.id, actor.role_id, MANAGE_ALL).await?;
    let target = commands::lock_target(&mut db, actor.user.id, global, goal)
        .await?
        .ok_or_else(commands::missing)?;
    if target.is_weekly_retrospective || !commands::remove(&mut db, goal, actor.user.id).await? {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The Goal is required, has sub-goals, or has an unresolved cycle.",
        ));
    }
    crate::core::events::Fact::GoalDeleted.commit(db).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn write_settings(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(input): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, &["GOAL_CONFIG_EDIT"], false).await?;
    if !authorize::lock_any(&mut db, actor.user.id, actor.role_id, MANAGE_ALL).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Global Agent management is required",
        ));
    }
    let config = windows::update(&mut db, input).await?;
    let result = config.status(true, chrono::Utc::now(), super::retrospective::timezone());
    db.commit().await?;
    Ok(Json(result))
}

async fn shared_referrers(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<ReferrerQuery>,
) -> Result<Json<Vec<referrers::ReferrerOption>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    if query.agent_id < 1 || query.q.chars().count() > 200 || query.q.contains('\0') {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid referrer query",
        ));
    }
    let users = crate::app::messenger::search_agent_users(
        &state,
        &actor,
        &headers,
        query.agent_id,
        &query.q,
        EDIT,
    )
    .await?;
    let mut db = transaction(&state, &actor, &headers, EDIT, true).await?;
    let global = authorize::check_any_in(&mut *db, &actor, MANAGE_ALL).await?;
    commands::lock_managed_agent(&mut db, query.agent_id, actor.user.id, global).await?;
    let rows = referrers::directory(&mut db, query.agent_id, actor.user.id, users).await?;
    db.commit().await?;
    Ok(Json(rows))
}

async fn shared_edit(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(Transaction<'static, Postgres>, bool), ApiError> {
    authorize::require_any(&state.pool, actor, headers, EDIT).await?;
    if headers
        .get("x-editorial-profile-version")
        .is_none_or(|value| value != "1")
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Editorial HTML profile 1 is required.",
        ));
    }
    let mut db = state.pool.begin().await?;
    crate::core::user::lock_account_sharing(&mut db).await?;
    if actor.web_session {
        actor.lock_web_session(&mut db, headers).await?;
    }
    if !authorize::lock_any(&mut db, actor.user.id, actor.role_id, EDIT).await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Goal access denied"));
    }
    let global = authorize::lock_any(&mut db, actor.user.id, actor.role_id, MANAGE_ALL).await?;
    Ok((db, global))
}

async fn finish_shared(
    mut db: Transaction<'static, Postgres>,
    actor: &Actor,
    global: bool,
    id: Uuid,
    notice: &str,
) -> Result<Json<Value>, ApiError> {
    let mut row = read::projected_detail(&mut db, id, actor.user.id, global)
        .await?
        .ok_or_else(commands::missing)?;
    let fields = row.as_object_mut().ok_or_else(ApiError::internal)?;
    fields.remove("manual_run_requested_at");
    let payload = if notice == "goal.resume" {
        serde_json::json!({"id":id,"revision":fields["revision"]})
    } else {
        serde_json::json!({"id":id})
    };
    crate::core::websocket::notify(&mut db, notice, None, payload).await?;
    db.commit().await?;
    Ok(Json(row))
}

async fn create_shared(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(input): Json<commands::NewGoal>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (mut db, global) = shared_edit(&state, &actor, &headers).await?;
    let goal = commands::create_shared(&mut db, &actor, global, input).await?;
    Ok((
        StatusCode::CREATED,
        finish_shared(db, &actor, global, goal, "goal.create").await?,
    ))
}

async fn update_goal<const NATIVE: bool>(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(goal): Path<Uuid>,
    Json(input): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let (mut db, global) = shared_edit(&state, &actor, &headers).await?;
    let facts = commands::update_shared(&mut db, (&actor).into(), global, goal, input, NATIVE, None).await?;
    if NATIVE {
        return finish_native_update(db, &actor, global, goal, facts).await;
    }
    finish_shared(db, &actor, global, goal, "goal.update").await
}

async fn resume_shared(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(goal): Path<Uuid>,
    Json(input): Json<commands::Revision>,
) -> Result<Json<Value>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, EDIT, false).await?;
    let global = authorize::lock_any(&mut db, actor.user.id, actor.role_id, MANAGE_ALL).await?;
    commands::activate(
        &mut db,
        actor.user.id,
        global,
        goal,
        input.expected_revision,
        false,
    )
    .await?;
    finish_shared(db, &actor, global, goal, "goal.resume").await
}

async fn run_shared(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(goal): Path<Uuid>,
    Json(input): Json<commands::Revision>,
) -> Result<Json<Value>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, EDIT, false).await?;
    let global = authorize::lock_any(&mut db, actor.user.id, actor.role_id, MANAGE_ALL).await?;
    commands::activate(
        &mut db,
        actor.user.id,
        global,
        goal,
        input.expected_revision,
        true,
    )
    .await?;
    finish_shared(db, &actor, global, goal, "goal.update").await
}

#[cfg(test)]
pub(super) mod tests;
