//! Queue a fresh judgment over existing candidate outputs for the Lab scheduler.
use super::*;
use crate::app::lab::{catalogue, datasets::commands::restore::fingerprint};
use serde_json::json;
use sqlx::PgConnection;

fn invalid(message: &str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

pub(super) fn rubric(mechanism: &str) -> Result<&'static Value, ApiError> {
    catalogue::mechanism(mechanism)
        .and_then(|item| item.get("rubric"))
        .ok_or_else(|| invalid("Invalid evaluation mechanism"))
}

// The worker validates the binding against the live provider before inference.
// Only the digest of the private configuration belongs in the run snapshot.
async fn snapshot(db: &mut PgConnection, id: i32) -> Result<Option<(Value, bool, bool)>, ApiError> {
    let row = crate::app::llm::profile_selection::lock_model_binding(db, id).await?;
    Ok(row.map(|(mut model, mut binding, chat, decision)| {
        // Historical benchmark fingerprints predate the provider catalogue.
        binding.as_object_mut().expect("model binding").remove("catalog_code");
        model["binding"] = json!(fingerprint(&binding));
        (model, chat, decision)
    }))
}

pub(in crate::app::lab) async fn model(
    db: &mut PgConnection,
    id: i32,
    mechanism: &str,
) -> Result<Option<(Value, bool)>, ApiError> {
    Ok(snapshot(db, id).await?.and_then(|(model, chat, decision)| {
        let allowed = match mechanism {
            "goal_tracking" => decision,
            "dispatcher" | "topic_classification" | "memory_extraction" => chat || decision,
            _ => chat,
        };
        allowed.then_some((model, decision))
    }))
}

pub(super) async fn chat(db: &mut PgConnection, id: i32) -> Result<Option<Value>, ApiError> {
    Ok(snapshot(db, id)
        .await?
        .and_then(|(model, chat, _)| chat.then_some(model)))
}

pub(super) async fn judge(
    db: &mut PgConnection,
    requested: Option<i32>,
    launch: Option<(&HeaderMap, &str)>,
) -> Result<(i32, Value, Value), ApiError> {
    let (default, effort) = super::start::configuration::profile(db).await?;
    let (id, frozen) = select_chat_model(
        db,
        requested.or(default),
        launch.map(|(headers, _)| headers),
        matches!(launch, Some((_, "dispatcher"))),
    )
    .await?;
    Ok((id, frozen, effort))
}

pub(in crate::app::lab) async fn generation_model(
    db: &mut PgConnection,
    requested: Option<i32>,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    let id = match requested {
        Some(id) => Some(id),
        None => super::start::configuration::profile(db).await?.0,
    };
    Ok(select_chat_model(db, id, Some(headers), true).await?.1)
}

async fn select_chat_model(
    db: &mut PgConnection,
    selected: Option<i32>,
    launch: Option<&HeaderMap>,
    explain_capability: bool,
) -> Result<(i32, Value), ApiError> {
    let unavailable = || match launch {
        None => invalid("Select an available chat model for the judge"),
        Some(headers) => {
            const MESSAGE: &str = "Configure the AI Lab analysis model in Providers & models first";
            invalid(localized(
                headers,
                [
                    MESSAGE,
                    "Configurez d’abord le modèle d’analyse du Lab IA dans Fournisseurs & modèles",
                    MESSAGE,
                ],
            ))
        }
    };
    let id = selected.ok_or_else(unavailable)?;
    let (frozen, chat, _) = snapshot(db, id).await?.ok_or_else(unavailable)?;
    if !chat {
        if let Some(headers) = launch.filter(|_| explain_capability) {
            const MESSAGE: &str = "The AI Lab LLM must support text chat";
            return Err(invalid(localized(
                headers,
                [
                    MESSAGE,
                    "Le LLM du Lab IA doit prendre en charge la conversation textuelle",
                    MESSAGE,
                ],
            )));
        }
        return Err(unavailable());
    }
    Ok((id, frozen))
}

pub(super) async fn rejudge(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<(String, Uuid)>, axum::extract::rejection::PathRejection>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Run>, ApiError> {
    let Path((mechanism, id)) = path.map_err(|_| invalid("Invalid evaluation run"))?;
    let admission = Admission::begin(&state, &actor, &headers, &mechanism).await?;
    let Json(data) =
        body.map_err(|_| ApiError::invalid_body("json_invalid", "Expected a judgment request"))?;
    let fields = data.as_object().ok_or_else(|| {
        ApiError::invalid_body("model_attributes_type", "Expected a judgment request")
    })?;
    let requested = fields
        .get("judge_llm_id")
        .filter(|value| !value.is_null())
        .map(|value| super::start::integer(value, "judge_llm_id"))
        .transpose()?;
    admission.rejudge(id, requested).await.map(Json)
}

impl Admission<'_> {
    async fn rejudge(mut self, id: Uuid, requested: Option<i32>) -> Result<Run, ApiError> {
        let tx = &mut self.tx;
        let mechanism = self.mechanism;
        let headers = self.headers;
        let (status, exhausted) = super::lock_state(tx, mechanism, id)
            .await?
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Benchmark not found"))?;
        if matches!(status.as_str(), "queued" | "running") {
            return Err(invalid("Wait for the active benchmark to finish"));
        }
        if exhausted {
            const EXHAUSTED: &str = "Benchmark budget exhausted; create a new benchmark";
            return Err(invalid(localized(
                headers,
                [
                    EXHAUSTED,
                    "Le budget du benchmark est épuisé ; créez un nouveau benchmark",
                    EXHAUSTED,
                ],
            )));
        }
        // A failed candidate is still a result. The scheduler records it as skipped.
        let saved: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM lab_evaluation_run_cases WHERE run_id=$1 AND deleted_at IS NULL)",
        )
        .bind(id)
        .fetch_one(&mut **tx)
        .await?;
        if !saved {
            return Err(invalid("No saved candidate output to judge"));
        }
        let (judge_id, model, effort) = judge(tx, requested, None).await?;
        let config = json!({
            "model": model,
            "rubric": rubric(mechanism)?,
            "pass_threshold": 75,
            "reasoning_effort": effort,
        });
        // Sequence numbers remain reserved even for retired campaigns.
        let run = sqlx::query_as::<_, Run>(concat!(
            r#"WITH campaign AS (
                 INSERT INTO lab_judgment_campaigns
                     (id,run_id,judge_llm_id,sequence,configuration,created_by,updated_by)
                 SELECT gen_random_uuid(),$1,$2,coalesce(max(sequence),0)+1,$3,$4,$4
                 FROM lab_judgment_campaigns WHERE run_id=$1
             ), pending AS (
                 UPDATE lab_evaluation_run_cases SET judge_output=NULL,score_percent=NULL,verdict=NULL,
                     score_details=score_details || '{"judge_status":"pending"}'::jsonb,
                     updated_at=now(),updated_by=$4 WHERE run_id=$1 AND deleted_at IS NULL
             )
             UPDATE lab_evaluation_runs r SET judge_llm_id=$2,judge_llm_snapshot=$5,
                 phase='judgment',status='queued',stop_reason=NULL,judged_cases=0,cancel_requested=false,
                 finished_at=NULL,score_percent=NULL,analysis_markdown=NULL,lease_token=NULL,
                 lease_expires_at=NULL,updated_at=now(),updated_by=$4 WHERE id=$1 RETURNING "#,
            include_str!("../run_columns.sql")
        ))
        .bind(id)
        .bind(judge_id)
        .bind(config)
        .bind(self.user)
        .bind(model)
        .fetch_one(&mut **tx)
        .await?;
        self.queue(run).await
    }
}

#[cfg(test)]
#[path = "../../tests/datasets/runs/rejudge/mod.rs"]
mod tests;
