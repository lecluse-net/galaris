use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, put},
};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};

use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};

use super::{
    catalogue::{self, Entry, Scope, Selection, SelectionError},
    configuration::{self, Configuration, Error, PipelineOption, Update},
};

#[cfg(test)]
mod tests;

const ACCESS: &str = "HARNESS_CONFIG_ACCESS";
const EDIT: &str = "HARNESS_CONFIG_EDIT";
const MANAGE_ALL: &str = "AGENT_MANAGE_ALL";
const AGENT_READ: &[&str] = &["AGENT_ACCESS", "AGENT_EDIT"];
const CATALOGUE_READ: &[&str] = &[ACCESS, EDIT, "AGENT_ACCESS", "AGENT_EDIT"];

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/harnesses/catalog", get(list_catalogue))
        .route("/api/harnesses/agents/{id}", get(read_selection))
        .route("/api/harnesses/pipeline-options", get(pipeline_options))
        .route("/api/harnesses/execution-configurations", get(list))
        .route("/api/harnesses/execution-configurations/{provider}", put(save))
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
    if !authorize::lock_any(db, actor.user.id, actor.role_id, privileges).await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, localized(headers, [
            "Missing Harness view privilege.",
            "Privilège de consultation des harnais manquant.",
            "缺少查看运行框架的权限。",
        ])));
    }
    Ok(Scope {
        user_id: actor.user.id,
        global: authorize::lock_any(db, actor.user.id, actor.role_id, &[MANAGE_ALL]).await?,
    })
}

async fn list_catalogue(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<CatalogueQuery>,
) -> Result<Json<Vec<Entry>>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let scope = read_scope(&mut tx, &actor, &headers, CATALOGUE_READ).await?;
    let catalogue = catalogue::list(&mut tx, Some(scope), query.enabled_only).await?;
    tx.commit().await?;
    Ok(Json(catalogue))
}

async fn read_selection(
    State(state): State<AppState>,
    actor: Actor,
    Path(id): Path<i32>,
    headers: HeaderMap,
) -> Result<Json<Selection>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let scope = read_scope(&mut tx, &actor, &headers, AGENT_READ).await?;
    let selection = catalogue::selection(&mut tx, &state, scope, id).await.map_err(|error| {
        let (status, messages) = match error {
            SelectionError::NotVisible if scope.global => (StatusCode::NOT_FOUND, [
                "Agent not found.", "Agent introuvable.", "找不到智能体。",
            ]),
            SelectionError::NotVisible => (StatusCode::FORBIDDEN, [
                "You cannot manage this Agent.", "Vous ne pouvez pas gérer cet agent.", "您无权管理此智能体。",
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
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<PipelineOption>>, ApiError> {
    authorize::require_any(
        &state.pool, &actor, &headers, &["WORK_CONFIG_ACCESS", "WORK_CONFIG_EDIT"],
    ).await?;
    Ok(Json(configuration::pipeline_options()))
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Configuration>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[ACCESS, EDIT]).await?;
    let mut db = state.pool.acquire().await?;
    configuration::list(&mut db).await.map(Json).map_err(|error| map_error(error, &headers))
}

async fn save(
    State(state): State<AppState>,
    actor: Actor,
    Path(provider): Path<String>,
    headers: HeaderMap,
    Json(update): Json<Update>,
) -> Result<Json<Configuration>, ApiError> {
    let mut tx = state.pool.begin().await?;
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &[EDIT]).await?
        || !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &[MANAGE_ALL]).await?
    {
        return Err(ApiError::new(StatusCode::FORBIDDEN, localized(&headers, [
            "Harness configuration editing and global Agent management are required.",
            "La modification des harnais et la gestion globale des agents sont requises.",
            "需要编辑运行框架配置和全局管理智能体的权限。",
        ])));
    }
    let saved = configuration::save(&mut tx, &provider, update, actor.user.id)
        .await.map_err(|error| map_error(error, &headers))?;
    tx.commit().await?;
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
