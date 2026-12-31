use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::app::work;
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::{AccountActor, Actor, account_language, lock_account_sharing},
};

use super::{
    catalogue::{self, Entry, Scope, Selection, SelectionError},
    changes::{self, Choice},
    configuration::{self, Configuration, Error, PipelineOption, Update},
};

#[cfg(test)]
#[path = "tests/router/mod.rs"]
mod tests;
mod endpoints;

const ACCESS: &str = "HARNESS_CONFIG_ACCESS";
const EDIT: &str = "HARNESS_CONFIG_EDIT";
const MANAGE_ALL: &str = "AGENT_MANAGE_ALL";
const AGENT_READ: &[&str] = &["AGENT_ACCESS", "AGENT_EDIT"];
const CATALOGUE_READ: &[&str] = &[ACCESS, EDIT, "AGENT_ACCESS", "AGENT_EDIT"];

pub(crate) fn routes() -> Router<AppState> {
    let assignment = get(read_selection).put(set_selection).delete(reset_selection);
    let endpoint = get(read_catalogue).put(endpoints::update).delete(delete_catalogue);
    let catalogue = get(list_catalogue).post(endpoints::create);
    let mut router = Router::new().route("/api/harnesses/catalog/probe", post(endpoints::probe));
    // Only the standalone runtime owns Work cancellation and follow-ups.
    router = router.route(
        "/api/harnesses/agents/{id}/work-blockers/terminate-paused",
        post(terminate_paused),
    );
    router
        .route("/api/harnesses/providers", get(providers))
        .route("/api/harnesses/catalog", catalogue)
        .route("/api/harnesses/catalog/{id}", endpoint)
        .route("/api/harnesses/agents/{id}", assignment)
        .route("/api/harnesses/execution-configurations", get(list))
        .route("/api/harnesses/execution-configurations/{provider}", put(save))
        .route("/api/harnesses/pipeline-options", get(pipeline_options))
        .route("/api/harnesses/agents/{id}/work-blockers", get(work_blockers))
}

async fn write_scope(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    privilege: &str,
    require_global: bool,
) -> Result<Scope, ApiError> {
    lock_account_sharing(db).await?;
    if actor.web_session {
        actor.lock_web_session(db, headers).await?;
    }
    let scope = read_scope(db, actor, headers, &[privilege]).await?;
    if require_global && !scope.global {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Global Agent management is required"));
    }
    Ok(scope)
}

fn change_error(error: changes::Error, headers: &HeaderMap) -> ApiError {
    use changes::Error;
    let (status, message) = match error {
        Error::Forbidden => return denied(headers),
        Error::AgentMissing => (StatusCode::NOT_FOUND, "Agent not found."),
        Error::HarnessMissing => (StatusCode::NOT_FOUND, "Harness not found."),
        Error::Disabled => (StatusCode::CONFLICT, "This Harness is disabled."),
        Error::Blocked => (StatusCode::CONFLICT, "The Harness cannot change while this agent has non-terminal WorkItems."),
        Error::Conflict => (StatusCode::CONFLICT, "This agent already owns a Harness assignment."),
        Error::InvalidDriver => (StatusCode::UNPROCESSABLE_ENTITY, "Unknown embedded Harness."),
        Error::Database(error) => return error.into(),
    };
    ApiError::new(status, message)
}

async fn set_selection(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
    Path(id): Path<i32>,
    body: Result<Json<Choice>, JsonRejection>,
) -> Result<(StatusCode, Json<Selection>), ApiError> {
    change_selection(&state, &actor, id, body.ok().map(|Json(choice)| choice)).await
}

async fn reset_selection(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
    Path(id): Path<i32>,
) -> Result<(StatusCode, Json<Selection>), ApiError> {
    let choice = Choice::Embedded { driver_code: "internal".into() };
    change_selection(&state, &actor, id, Some(choice)).await
}

pub(crate) async fn assign_endpoint(
    tx: &mut Transaction<'_, Postgres>,
    state: &AppState,
    actor: i32,
    global: bool,
    agent: i32,
    harness_id: Uuid,
    headers: &HeaderMap,
) -> Result<Vec<crate::core::store::Invalidation>, ApiError> {
    let scope = Scope { user_id: actor, global };
    let invalidations = changes::select(tx, scope, actor, agent, Choice::Endpoint { harness_id })
        .await
        .map_err(|error| change_error(error, headers))?;
    if super::external::resolve(tx, agent, state.encryption.as_deref()).await?.is_none() {
        return Err(ApiError::new(StatusCode::CONFLICT, "The selected Harness is unavailable."));
    }
    Ok(invalidations)
}

async fn change_selection(
    state: &AppState,
    actor: &Actor,
    id: i32,
    choice: Option<Choice>,
) -> Result<(StatusCode, Json<Selection>), ApiError> {
    let headers = account_language(state, actor.user.language.as_deref()).await?;
    let mut tx = state.pool.begin().await?;
    let scope = write_scope(&mut tx, actor, &headers, "AGENT_EDIT", false).await?;
    let choice = choice.ok_or_else(|| ApiError::invalid_body("value_error", "Invalid Harness selection"))?;
    let invalidations = match choice {
        Choice::Endpoint { harness_id } => {
            assign_endpoint(&mut tx, state, actor.user.id, scope.global, id, harness_id, &headers).await?
        }
        Choice::Embedded { .. } => changes::select(&mut tx, scope, actor.user.id, id, choice)
            .await
            .map_err(|error| change_error(error, &headers))?,
    };
    let selected = catalogue::selection(&mut tx, state.encryption.is_some(), scope, id).await
        .map_err(|error| match error {
            SelectionError::Database(error) => error.into(),
            _ => ApiError::new(StatusCode::CONFLICT, "The agent Harness selection is inconsistent."),
        })?;
    crate::core::store::Invalidation::commit_all(tx, invalidations).await?;
    Ok((StatusCode::ACCEPTED, Json(selected)))
}

async fn delete_catalogue(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let headers = account_language(&state, actor.user.language.as_deref()).await?;
    let mut tx = state.pool.begin().await?;
    write_scope(&mut tx, &actor, &headers, EDIT, true).await?;
    changes::remove(&mut tx, actor.user.id, id).await.map_err(|error| change_error(error, &headers))?;
    crate::core::store::Invalidation::tables(&["harness_execution_configurations", "agents"]).commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn denied(headers: &HeaderMap) -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, localized(headers, [
        "Access denied by assertion rule",
        "Accès refusé par la règle d’autorisation",
        "断言规则拒绝访问",
    ]))
}

async fn providers(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
) -> Result<Json<serde_json::Value>, ApiError> {
    let headers = account_language(&state, actor.user.language.as_deref()).await?;
    authorize::require_any(&state.pool, &actor, &headers, &["AGENT_ACCESS", "AGENT_EDIT", ACCESS, EDIT]).await?;
    Ok(Json(catalogue::providers()))
}

async fn work_blockers(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
    Path(id): Path<i32>,
) -> Result<Json<work::HarnessBlockers>, ApiError> {
    let headers = account_language(&state, actor.user.language.as_deref()).await?;
    read_blockers(&state, &actor, id, &headers).await.map(Json)
}

async fn terminate_paused(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
    Path(id): Path<i32>,
) -> Result<Json<work::HarnessBlockers>, ApiError> {
    let headers = account_language(&state, actor.user.language.as_deref()).await?;
    let observed = read_blockers(&state, &actor, id, &headers).await?;
    crate::app::orchestration::work::native_router::terminate_paused(&state, &actor, id, &observed, &headers).await?;
    read_blockers(&state, &actor, id, &headers).await.map(Json)
}

async fn read_blockers(
    state: &AppState,
    actor: &Actor,
    id: i32,
    headers: &HeaderMap,
) -> Result<work::HarnessBlockers, ApiError> {
    let mut tx = state.pool.begin().await?;
    let grants = authorize::lock_granted_codes_in(
        &mut tx, actor.user.id, actor.role_id, &["WORK_EDIT", MANAGE_ALL],
    ).await?;
    if !grants.contains("WORK_EDIT") {
        return Err(authorize::missing_privileges(headers, &["WORK_EDIT"]));
    }
    let manager = crate::app::agent::lock_manager(&mut tx, id).await?;
    if manager != Some(actor.user.id) && !grants.contains(MANAGE_ALL) {
        return Err(denied(headers));
    }
    let blockers = work::harness_blockers(&mut tx, id).await?;
    tx.commit().await?;
    Ok(blockers)
}

#[derive(Deserialize)]
struct CatalogueQuery {
    #[serde(default)]
    enabled_only: bool,
}

async fn read_scope(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<Scope, ApiError> {
    let mut codes = privileges.to_vec();
    codes.push(MANAGE_ALL);
    let grants = authorize::lock_granted_codes_in(db, actor.user.id, actor.role_id, &codes).await?;
    if !privileges.iter().any(|code| grants.contains(*code)) {
        return Err(authorize::missing_privileges(headers, privileges));
    }
    Ok(Scope {
        user_id: actor.user.id,
        global: grants.contains(MANAGE_ALL),
    })
}

async fn list_catalogue(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
    Query(query): Query<CatalogueQuery>,
) -> Result<Json<Vec<Entry>>, ApiError> {
    let headers = account_language(&state, actor.user.language.as_deref()).await?;
    let mut tx = state.pool.begin().await?;
    let scope = read_scope(&mut tx, &actor, &headers, CATALOGUE_READ).await?;
    let catalogue = catalogue::list(&mut tx, scope, query.enabled_only, None).await?;
    tx.commit().await?;
    Ok(Json(catalogue))
}

async fn read_catalogue(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
    Path(id): Path<Uuid>,
) -> Result<Json<Entry>, ApiError> {
    let headers = account_language(&state, actor.user.language.as_deref()).await?;
    let mut tx = state.pool.begin().await?;
    let scope = read_scope(&mut tx, &actor, &headers, &[ACCESS, EDIT]).await?;
    let entry = catalogue::list(&mut tx, scope, false, Some(id)).await?
        .pop().ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Harness not found."))?;
    tx.commit().await?;
    Ok(Json(entry))
}

async fn read_selection(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
    Path(id): Path<i32>,
) -> Result<Json<Selection>, ApiError> {
    let headers = account_language(&state, actor.user.language.as_deref()).await?;
    let mut tx = state.pool.begin().await?;
    let scope = read_scope(&mut tx, &actor, &headers, AGENT_READ).await?;
    let selection = catalogue::selection(&mut tx, state.encryption.is_some(), scope, id).await.map_err(|error| {
        let (status, messages) = match error {
            SelectionError::NotVisible if !scope.global => return denied(&headers),
            SelectionError::MissingHarness => return ApiError::new(StatusCode::CONFLICT, "The selected Harness no longer exists."),
            SelectionError::NotVisible => (StatusCode::NOT_FOUND, [
                "Agent not found.", "Agent introuvable.", "找不到智能体。",
            ]),
            SelectionError::Inconsistent => (StatusCode::CONFLICT, [
                "The Agent Harness assignment is inconsistent.",
                "L’affectation du harnais de l’agent est incohérente.",
                "智能体的运行框架分配不一致。",
            ]),
            SelectionError::Database(error) => return error.into(),
        };
        ApiError::new(status, localized(&headers, messages))
    })?;
    tx.commit().await?;
    Ok(Json(selection))
}

async fn pipeline_options(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
) -> Result<Json<Vec<PipelineOption>>, ApiError> {
    let headers = account_language(&state, actor.user.language.as_deref()).await?;
    authorize::require_any(
        &state.pool, &actor, &headers, &["WORK_CONFIG_ACCESS", "WORK_CONFIG_EDIT"],
    ).await?;
    Ok(Json(configuration::pipeline_options()))
}

async fn list(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
) -> Result<Json<Vec<Configuration>>, ApiError> {
    let headers = account_language(&state, actor.user.language.as_deref()).await?;
    authorize::require_any(&state.pool, &actor, &headers, &[ACCESS, EDIT]).await?;
    configuration::list(&state.pool).await.map(Json).map_err(|error| map_error(error, &headers))
}

async fn save(
    State(state): State<AppState>,
    AccountActor(actor): AccountActor,
    Path(provider): Path<String>,
    body: Result<Json<Update>, JsonRejection>,
) -> Result<Json<Configuration>, ApiError> {
    let headers = account_language(&state, actor.user.language.as_deref()).await?;
    let mut tx = state.pool.begin().await?;
    write_scope(&mut tx, &actor, &headers, EDIT, true).await?;
    let Json(update) = body.map_err(|_| map_error(Error::InvalidPolicy, &headers))?;
    let saved = configuration::save(&mut tx, &provider, update, actor.user.id)
        .await.map_err(|error| map_error(error, &headers))?;
    crate::core::store::commit(tx, &state.pool, &["harness_execution_configurations"]).await?;
    Ok(Json(saved))
}

fn map_error(error: Error, headers: &HeaderMap) -> ApiError {
    let (status, messages) = match error {
        Error::UnknownProvider => (StatusCode::NOT_FOUND, [
            "Unknown Harness provider.", "Fournisseur de harnais inconnu.", "未知的运行框架提供方。",
        ]),
        Error::InvalidPolicy => (StatusCode::UNPROCESSABLE_ENTITY, [
            "Invalid execution policy for this Harness.",
            "La politique d’exécution de ce harnais est invalide.", "此运行框架的执行策略无效。",
        ]),
        Error::InvalidStoredPolicy => (StatusCode::INTERNAL_SERVER_ERROR, [
            "The saved Harness policy is invalid.",
            "La politique enregistrée du harnais est invalide.", "保存的运行框架策略无效。",
        ]),
        Error::Conflict => (StatusCode::CONFLICT, [
            "The Harness configuration changed. Reload it before saving.",
            "La configuration du harnais a changé. Rechargez-la avant d’enregistrer.",
            "运行框架配置已更改。请重新加载后再保存。",
        ]),
        Error::Database(error) => return error.into(),
    };
    ApiError::new(status, localized(headers, messages))
}
