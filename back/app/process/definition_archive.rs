//! Human archive and revision restore share the same lock as the editor.
use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};

use super::{
    definition_detail,
    definition_store::{Current, Save, WRITE, set_archived},
};
use crate::core::{
    authorize,
    events::Fact,
    http::{ApiError, AppState, query_flag},
    user::Actor,
};

pub(super) mod impact;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/processes/internal/definitions/{code}/archive",
            post(archive),
        )
        .route(
            "/api/processes/internal/definitions/{code}/restore",
            post(restore),
        )
}

#[derive(Deserialize)]
struct Archive {
    archived: Option<String>,
    confirm_call_impact: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Restore {
    revision: i32,
    expected_revision: i32,
    confirm_call_impact: Option<String>,
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid Process revision request",
    )
}

pub(super) fn review(value: Option<&str>) -> Result<Option<&str>, ApiError> {
    if value
        .is_some_and(|s| s.len() != 64 || !s.bytes().all(|c| matches!(c,b'0'..=b'9'|b'a'..=b'f')))
    {
        return Err(invalid());
    }
    Ok(value)
}

async fn archive(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(code): Path<String>,
    input: Result<Query<Archive>, QueryRejection>,
) -> Result<Response, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, WRITE).await?;
    let Query(input) = input.map_err(|_| invalid())?;
    let archived = query_flag(input.archived.as_deref())?.unwrap_or(true);
    let review = review(input.confirm_call_impact.as_deref())?;
    let mut tx = state.pool.begin().await?;
    let row = Current::lock(&mut tx, &code, &actor, &headers, false).await?;
    if archived
        && let Some(reply) = impact::check(&mut tx, &actor, &row, &code, None, review).await?
    {
        return Ok(reply);
    }
    let mut facts = Vec::new();
    if set_archived(&mut tx, row.id, archived, actor.user.id).await? {
        facts.push(if archived {
            Fact::ProcessDefinitionArchived
        } else {
            Fact::ProcessDefinitionRestored
        });
    }
    Ok(definition_detail::finish_response(tx, row.id, &actor, false, facts)
        .await?
        .into_response())
}

async fn restore(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(code): Path<String>,
    input: Result<Json<Restore>, JsonRejection>,
) -> Result<Response, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, WRITE).await?;
    let Json(input) = input.map_err(|_| invalid())?;
    if input.revision < 1 || input.expected_revision < 1 {
        return Err(invalid());
    }
    let review = review(input.confirm_call_impact.as_deref())?;
    let mut tx = state.pool.begin().await?;
    let row = Current::lock(&mut tx, &code, &actor, &headers, false).await?;
    let (xml, sources) = row
        .restore_source(&mut tx, input.revision, input.expected_revision)
        .await?;
    let proposed = tokio::task::spawn_blocking(move || {
        let model = definition_detail::compiled(&xml);
        (xml, model)
    })
    .await
    .map_err(|_| ApiError::internal())?;
    let (xml, Some(model)) = proposed else {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Unsupported Process revision",
        ));
    };
    if model["declared_executable"] == false {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "A saved Process must be executable",
        ));
    }
    if let Some(reply) = impact::check(
        &mut tx,
        &actor,
        &row,
        &code,
        Some((format!("restore:{}", input.revision), &model)),
        review,
    )
    .await?
    {
        return Ok(reply);
    }
    let mut facts = Vec::new();
    let changes = Save {
        id: row.id,
        expected: input.expected_revision,
        xml: &xml,
        sources: sources.as_ref(),
        title: None,
        description: None,
        author: None,
    }
    .apply(&mut tx, actor.user.id)
    .await?;
    if changes.revised {
        facts.push(Fact::ProcessDefinitionRevised);
        facts.push(Fact::ProcessDefinitionRevisionRestored);
    }
    Ok(definition_detail::finish_response(tx, row.id, &actor, true, facts)
        .await?
        .into_response())
}

#[cfg(test)]
#[path = "tests/definition_archive/mod.rs"]
mod tests;
#[cfg(test)]
pub(super) use tests::verify;
