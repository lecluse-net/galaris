//! Turn a journal entry, a completed activity or a recorded inference into
//! a frozen Lab case. The dataset is locked only after external source I/O.
pub(super) mod call;
pub(super) mod memory;
#[cfg(test)]
#[path = "tests/from_source/mod.rs"]
mod tests;

use crate::core::authorize::ActorGrants as _;
use super::{
    datasets::{
        self,
        cases::Case,
        commands::restore::{self, Prepared},
        store::{self, imports::{self, CapturedCase}},
    },
    mcp::source_import,
};
use crate::core::{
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
    let codes = datasets::permissions(mechanism)?;
    let mut tx = state.pool.begin().await?;
    let grants = actor.lock_grants(&mut tx, headers, &codes[1..], &["AGENT_MANAGE_ALL"]).await?;
    Ok((tx, (!grants.contains("AGENT_MANAGE_ALL")).then_some(actor.user.id)))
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
    store::require_dataset(&mut tx, &mechanism, dataset, &headers).await?;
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
    if !crate::app::messenger::lock_managed_message(tx, source, owner).await? {
        return Err(datasets::cases::missing(headers));
    }
    let journal: Value = sqlx::query_scalar(include_str!("mcp/source_import.sql"))
        .bind(source)
        .bind(true)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| datasets::cases::missing(headers))?;
    let page = source_import::topic_case(journal, &json!(source), name).map_err(|_| invalid())?;
    // Empty topic labels are intentional. The editor must complete them before a run.
    page.insert(tx, dataset, "topic_classification", Some(creator))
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
    let info = imports::lock_target(tx, dataset, mechanism)
        .await?
        .ok_or_else(|| datasets::missing_dataset(headers))?;
    let prepared = restore::prepare_import(tx, mechanism, info, &mut source.capture, &confirmation)
        .await
        .map_err(|error| match error {
            crate::app::inference::contracts::InferenceError::Storage => ApiError::internal(),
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
    let row = CapturedCase {
        name,
        input,
        output,
        reference: source.reference,
        captured: source.capture,
        readiness,
        work: source.work,
        revision: source.revision,
    }
    .insert(tx, dataset, mechanism, creator)
    .await?
    .ok_or_else(|| datasets::missing_dataset(headers))?;
    Ok(Ok(row))
}
