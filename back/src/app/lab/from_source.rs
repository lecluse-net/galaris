//! Turn a journal entry, a completed activity or a recorded inference into
//! a frozen Lab case. The dataset is locked only after external source I/O.
pub(super) mod call;
pub(super) mod memory;
#[cfg(test)]
mod tests;

use super::{
    datasets::{
        self,
        cases::Case,
        commands::restore::{self, Prepared},
    },
    mcp::source_import,
};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};
use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx = Transaction<'static, Postgres>;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/evaluation/{mechanism}/datasets/{id}/cases/from-source",
        post(import),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    source_id: Option<Uuid>,
    call_id: Option<Uuid>,
    name: Option<String>,
    confirmation_token: Option<String>,
}

pub(super) struct Capture {
    pub name: String,
    pub work: Option<Uuid>,
    pub revision: Option<i32>,
    pub reference: Value,
    pub capture: Value,
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid evaluation source",
    )
}

pub(super) async fn scope(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    mechanism: &str,
) -> Result<(Tx, Option<i32>), ApiError> {
    let mut tx = datasets::access(state, actor, headers, mechanism, true).await?;
    let global =
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    Ok((tx, (!global).then_some(actor.user.id)))
}

async fn import(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, dataset)): Path<(String, Uuid)>,
    input: Result<Json<Request>, JsonRejection>,
) -> Result<Response, ApiError> {
    let (mut tx, owner) = scope(&state, &actor, &headers, &mechanism).await?;
    let Json(input) = input.map_err(|_| invalid())?;
    if input
        .source_id
        .zip(input.call_id)
        .is_some_and(|(a, b)| a != b)
        || input
            .name
            .as_ref()
            .is_some_and(|v| v.contains('\0') || v.chars().count() > 400)
        || input
            .confirmation_token
            .as_ref()
            .is_some_and(|v| v.chars().count() != 64)
    {
        return Err(invalid());
    }
    let source = input.source_id.or(input.call_id).ok_or_else(invalid)?;
    sqlx::query("SELECT id FROM lab_evaluation_datasets WHERE id=$1 AND mechanism=$2 AND deleted_at IS NULL")
        .bind(dataset).bind(&mechanism).fetch_optional(&mut *tx).await?
        .ok_or_else(||datasets::missing_dataset(&headers))?;
    let name = input.name.filter(|n| !n.is_empty());
    let saved = if mechanism == "topic_classification" {
        topic(
            &mut tx,
            dataset,
            source,
            owner,
            name.as_deref(),
            actor.user.id,
            &headers,
        )
        .await?
    } else {
        let loaded = if mechanism == "memory_extraction" {
            let result =
                Box::pin(memory::load(tx, &state, &actor, &headers, source, owner)).await?;
            tx = result.0;
            result.1
        } else {
            call::load(&mut tx, &mechanism, &headers, source, owner).await?
        };
        match save(
            &mut tx,
            dataset,
            &mechanism,
            name,
            json!(input.confirmation_token),
            loaded,
            Some(actor.user.id),
            &headers,
        )
        .await?
        {
            Ok(row) => row,
            Err(detail) => {
                tx.rollback().await?;
                return Ok((StatusCode::CONFLICT, Json(json!({"detail":detail}))).into_response());
            }
        }
    };
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(saved)).into_response())
}

async fn topic(
    tx: &mut Tx,
    dataset: Uuid,
    source: Uuid,
    owner: Option<i32>,
    name: Option<&str>,
    creator: i32,
    headers: &HeaderMap,
) -> Result<Case, ApiError> {
    // Freeze the manager's link to the journal before loading any room history.
    sqlx::query(
        "SELECT m.id FROM messenger_messages m
        JOIN connections c ON c.id=m.connection_id JOIN agents a ON a.id=c.agent_id
        WHERE m.id=$1 AND m.deleted_at IS NULL AND a.deleted_at IS NULL
          AND ($2::integer IS NULL OR a.user_id=$2) FOR SHARE OF m,c,a",
    )
    .bind(source)
    .bind(owner)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| datasets::cases::missing(headers))?;
    let journal: Value = sqlx::query_scalar(include_str!("mcp/source_import.sql"))
        .bind(source)
        .bind(true)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| datasets::cases::missing(headers))?;
    let page = source_import::topic_case(journal, &json!(source), name).map_err(|_| invalid())?;
    // Empty topic labels are intentional. The editor must complete them before a run.
    sqlx::query_as(
        "INSERT INTO lab_evaluation_cases(id,dataset_id,name,enabled,readiness,
                  input_data,expected_output,reference,source_capture,created_by)
         SELECT gen_random_uuid(),id,$2,true,'draft',$3,$4,$5,$6,$7 FROM lab_evaluation_datasets
         WHERE id=$1 AND mechanism='topic_classification' AND deleted_at IS NULL
         FOR SHARE RETURNING *",
    )
    .bind(dataset)
    .bind(page.name)
    .bind(page.input)
    .bind(page.output)
    .bind(page.reference)
    .bind(page.captured)
    .bind(creator)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| datasets::missing_dataset(headers))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn save(
    tx: &mut Tx,
    dataset: Uuid,
    mechanism: &str,
    name: Option<String>,
    confirmation: Value,
    mut source: Capture,
    creator: Option<i32>,
    headers: &HeaderMap,
) -> Result<Result<Case, Value>, ApiError> {
    let info = sqlx::query_as(
        "SELECT id,revision,name,parameters,configuration FROM lab_evaluation_datasets
          WHERE id=$1 AND mechanism=$2 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(dataset)
    .bind(mechanism)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| datasets::missing_dataset(headers))?;
    let prepared = restore::prepare_import(tx, mechanism, info, &mut source.capture, &confirmation)
        .await
        .map_err(|error| match error {
            crate::app::harness::contracts::InferenceError::Storage => ApiError::internal(),
            _ => invalid(),
        })?;
    let (input, output, mut readiness) = match prepared {
        Prepared::Confirmation(detail) => return Ok(Err(detail)),
        Prepared::Case {
            input,
            output,
            readiness,
        } => (input, output, readiness),
    };
    if source.capture["llm"]["llm_call_id"].is_string()
        && matches!(
            source.capture["fidelity"].as_str(),
            Some("captured" | "context_requires_review")
        )
    {
        source.capture["output"] = output.clone();
    }
    if mechanism == "memory_extraction" {
        readiness = "draft";
    }
    if mechanism == "work_analysis" && source.capture["llm"].is_null() {
        readiness = "draft";
        source
            .capture
            .as_object_mut()
            .ok_or_else(invalid)?
            .remove("output");
    }
    let name = name
        .as_deref()
        .filter(|v| !v.is_empty())
        .map(str::trim)
        .unwrap_or(&source.name)
        .chars()
        .take(400)
        .collect::<String>();
    let row=sqlx::query_as("INSERT INTO lab_evaluation_cases(id,dataset_id,name,enabled,readiness,
         input_data,expected_output,reference,source_capture,source_work_id,source_work_revision,created_by)
         VALUES(gen_random_uuid(),$1,$2,true,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING *")
        .bind(dataset).bind(name).bind(readiness).bind(input).bind(output).bind(source.reference)
        .bind(source.capture).bind(source.work).bind(source.revision).bind(creator)
        .fetch_one(&mut **tx).await?;
    Ok(Ok(row))
}
