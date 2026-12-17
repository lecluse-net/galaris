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

use super::{definition_detail, run_access::NATIVE_WRITE_ACL, sharing_router::definition_access};
use crate::core::{
    authorize,
    events::Fact,
    http::{ApiError, AppState, query_flag},
    user::Actor,
};

pub(super) mod impact;

pub(super) const WRITE: &[&str] = &["PROCESS_EDIT", "PROCESS_ADMIN"];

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

#[derive(sqlx::FromRow)]
pub(super) struct Current {
    pub(super) id: i32,
    pub(super) revision: i32,
    archived: bool,
    pub(super) bpmn_xml: String,
}

pub(super) async fn lock(
    tx: &mut Transaction<'_, Postgres>,
    code: &str,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<Current, ApiError> {
    let current = sqlx::query_as(
        "SELECT id,revision,archived,bpmn_xml FROM public.process_definitions
         WHERE code=$1 AND bpmn_xml IS NOT NULL AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(code)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Process not found"))?;
    actor.lock_grant(tx, headers, WRITE).await?;
    definition_access(tx, code, actor, NATIVE_WRITE_ACL).await?;
    Ok(current)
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
    let row = lock(&mut tx, &code, &actor, &headers).await?;
    if archived {
        if let Some(reply) = impact::check(&mut tx, &actor, &row, &code, None, review).await? {
            return Ok(reply);
        }
        discard(&mut tx, row.id).await?;
    }
    let update = sqlx::query(
        "UPDATE public.process_definitions SET archived=$2,updated_at=clock_timestamp(),updated_by=$3
         WHERE id=$1 AND archived<>$2",
    )
    .bind(row.id)
    .bind(archived)
    .bind(actor.user.id)
    .execute(&mut *tx)
    .await?;
    let mut facts = Vec::new();
    if update.rows_affected() == 1 {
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
    let row = lock(&mut tx, &code, &actor, &headers).await?;
    let (xml, sources): (String, Option<Value>) = sqlx::query_as(
        "SELECT bpmn_xml,bpmn_sources FROM public.process_definition_revisions
         WHERE process_id=$1 AND revision=$2 FOR SHARE",
    )
    .bind(row.id)
    .bind(input.revision)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Process revision not found"))?;
    if row.revision != input.expected_revision {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Process revision changed; reload before saving",
        ));
    }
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
    if store_revision(&mut tx, row.id, actor.user.id, &xml, sources.as_ref()).await? {
        facts.push(Fact::ProcessDefinitionRevised);
        facts.push(Fact::ProcessDefinitionRevisionRestored);
    }
    Ok(definition_detail::finish_response(tx, row.id, &actor, true, facts)
        .await?
        .into_response())
}

async fn discard(tx: &mut Transaction<'_, Postgres>, id: i32) -> Result<(), ApiError> {
    sqlx::query("DELETE FROM public.process_parallel_start_groups WHERE process_id=$1")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// The caller must lock the definition and validate the expected revision first.
/// A save always advances the editor lock. Only changed content adds history.
pub(super) async fn store_revision(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
    user: i32,
    xml: &str,
    sources: Option<&Value>,
) -> Result<bool, ApiError> {
    let (revision, changed): (i32, bool) = sqlx::query_as(
        "WITH content AS (
            SELECT d.id,d.bpmn_xml IS DISTINCT FROM $2 OR
                coalesce(r.bpmn_sources,'null'::jsonb)<>coalesce($3::jsonb,'null'::jsonb) AS changed
            FROM public.process_definitions d LEFT JOIN public.process_definition_revisions r
              ON r.process_id=d.id AND r.revision=d.revision WHERE d.id=$1
         )
         UPDATE public.process_definitions d SET bpmn_xml=$2,revision=d.revision+content.changed::int,
                lock_version=d.lock_version+1,updated_by=$4,updated_at=clock_timestamp()
         FROM content WHERE d.id=content.id RETURNING d.revision,content.changed",
    )
    .bind(id).bind(xml).bind(sources).bind(user)
    .fetch_one(&mut **tx).await?;
    if changed {
        discard(tx, id).await?;
        sqlx::query(
            "INSERT INTO public.process_definition_revisions(id,process_id,revision,bpmn_xml,bpmn_sources)
             VALUES(gen_random_uuid(),$1,$2,$3,$4)",
        )
        .bind(id).bind(revision).bind(xml).bind(sources)
        .execute(&mut **tx).await?;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::verify;
