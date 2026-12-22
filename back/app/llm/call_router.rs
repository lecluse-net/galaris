//! Human supervision of physical inference calls.

use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::NaiveDate;
use serde::Deserialize;
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};

use super::call_read::{self, CallRead};

pub(crate) use super::call_read::{ACCESS, archived_notice, visible_notice};

mod control;
pub(crate) fn control_routes() -> Router<AppState> {
    control::routes()
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/llm-calls", get(list))
        .route("/api/llm-calls/running", get(running))
        .route("/api/llm-calls/history", get(history))
        .route("/api/llm-calls/retention/preview", get(preview))
        .route("/api/llm-calls/{id}", get(detail))
}

async fn preview(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<std::collections::BTreeMap<String, i64>>, ApiError> {
    let (mut tx, owner) = scope(&state, &actor, &headers, &["LLM_CALL_PURGE"]).await?;
    let result = call_read::preview(&mut tx, owner).await?;
    tx.commit().await?;
    Ok(Json(result))
}

async fn scope(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<(sqlx::Transaction<'static, sqlx::Postgres>, Option<i32>), ApiError> {
    // Read grants, agent ownership and call state from the same DB snapshot.
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    let (access, global) = call_read::access(&mut tx, actor, privileges).await?;
    if !access {
        if privileges != ACCESS {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Missing privilege: ['LLM_CALL_PURGE']",
            ));
        }
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                headers,
                [
                    "Missing privilege: ['LLM_CALL_ACCESS', 'LLM_CALL_CONTROL']",
                    "Privilège manquant : ['LLM_CALL_ACCESS', 'LLM_CALL_CONTROL']",
                    "缺少权限：['LLM_CALL_ACCESS', 'LLM_CALL_CONTROL']",
                ],
            ),
        ));
    }
    Ok((tx, (!global).then_some(actor.user.id)))
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    axum::extract::Path(raw): axum::extract::Path<String>,
) -> Result<Json<CallRead>, ApiError> {
    let (mut tx, owner) = scope(&state, &actor, &headers, ACCESS).await?;
    let query = call_read::Selection {
        id: Some(raw.parse().map_err(|_| invalid_filters(&headers))?),
        ..Default::default()
    };
    let mut call = call_read::list(&mut tx, owner, query)
        .await?
        .pop()
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                localized(
                    &headers,
                    [
                        "LLM call not found",
                        "Appel LLM introuvable",
                        "未找到 LLM 调用",
                    ],
                ),
            )
        })?;
    call_read::tools::attach(&mut tx, state.encryption.as_deref(), std::slice::from_mut(&mut call)).await?;
    tx.commit().await?;
    Ok(Json(call))
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Vec<(String, String)>>, QueryRejection>,
) -> Result<Json<Vec<CallRead>>, ApiError> {
    let (mut tx, owner) = scope(&state, &actor, &headers, ACCESS).await?;
    let Query(values) = query.map_err(|_| invalid_filters(&headers))?;
    let mut selection = call_read::Selection::default();
    for (name, value) in values {
        let id = || value.parse::<Uuid>().map_err(|_| invalid_filters(&headers));
        match name.as_str() {
            "work_id" => selection.work_id = Some(id()?),
            "work_attempt_id" => selection.attempt = Some(id()?),
            "conversation_round_id" => selection.round = Some(id()?),
            "deep_room_id" => selection.room = Some(id()?),
            "process_run_id" => selection.process = Some(id()?),
            "work_ids" | "agent_run_ids" => {
                let ids = if name == "work_ids" {
                    &mut selection.work_ids
                } else {
                    &mut selection.agent_run_ids
                };
                let ids = ids.get_or_insert_with(Vec::new);
                if ids.len() >= 50 {
                    return Err(invalid_filters(&headers));
                }
                ids.push(id()?);
            }
            "limit" => {
                selection.limit = Some(
                    value
                        .parse()
                        .ok()
                        .filter(|n| (1..=500).contains(n))
                        .ok_or_else(|| invalid_filters(&headers))?,
                )
            }
            _ => (),
        }
    }
    let scoped = selection.round.is_some() || selection.work_id.is_some();
    let mut calls = call_read::list(&mut tx, owner, selection).await?;
    if scoped {
        call_read::tools::attach(&mut tx, state.encryption.as_deref(), &mut calls).await?;
    }
    tx.commit().await?;
    Ok(Json(calls))
}

#[derive(Deserialize)]
struct HistoryQuery {
    page: Option<i64>,
    page_size: Option<i64>,
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
    deep_room_id: Option<Uuid>,
    errors_only: Option<String>,
}

async fn history(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<HistoryQuery>, QueryRejection>,
) -> Result<Json<call_read::Page>, ApiError> {
    let (mut tx, owner) = scope(&state, &actor, &headers, ACCESS).await?;
    let Query(query) = query.map_err(|_| invalid_filters(&headers))?;
    let page = query.page.unwrap_or(1);
    let size = query.page_size.unwrap_or(50);
    if page < 1 || !(1..=500).contains(&size) {
        return Err(invalid_filters(&headers));
    }
    let filter = call_read::History {
        page,
        size,
        offset: (page - 1)
            .checked_mul(size)
            .ok_or_else(|| invalid_filters(&headers))?,
        from: query.date_from,
        to: query.date_to,
        room: query.deep_room_id,
        errors: crate::core::http::query_flag(query.errors_only.as_deref())?.unwrap_or(false),
    };
    let result = call_read::history(&mut tx, owner, filter).await?;
    tx.commit().await?;
    Ok(Json(result))
}

#[derive(Deserialize)]
struct RunningQuery {
    limit: Option<i64>,
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
    deep_room_id: Option<Uuid>,
}

async fn running(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<RunningQuery>, QueryRejection>,
) -> Result<Json<Vec<CallRead>>, ApiError> {
    let (mut tx, owner) = scope(&state, &actor, &headers, ACCESS).await?;
    let Query(query) = query.map_err(|_| invalid_filters(&headers))?;
    let limit = query.limit.unwrap_or(10);
    if !(1..=50).contains(&limit) {
        return Err(invalid_filters(&headers));
    }
    let calls = call_read::running(
        &mut tx,
        owner,
        query.date_from,
        query.date_to,
        query.deep_room_id,
        limit,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(calls))
}

fn invalid_filters(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid active-call filters.",
                "Filtres d’appels en cours invalides.",
                "正在运行的调用筛选条件无效。",
            ],
        ),
    )
}

#[cfg(test)]
mod tests;
