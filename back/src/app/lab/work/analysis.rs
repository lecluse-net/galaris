//! An independent diagnosis of a registered Work. Evidence stays in the
//! canonical services. Only the diagnostic and aggregate coverage are appended.
use super::{Diagnosis, Evidence, edit_scope, missing};
use crate::{
    app::lab::{
        datasets::{case_edit, from_work::work_analysis::work_analysis, preview, runs},
        mcp::REGISTRY,
        operations::Execution,
        worker,
        worker::interactive::{Subject, structured_operation},
    },
    core::{
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use std::time::Instant;
use uuid::Uuid;

#[cfg(test)]
pub(in crate::app::lab) mod tests;

const MECHANISM: &str = "work_analysis";

#[derive(Deserialize)]
pub(in crate::app::lab) struct Request {
    #[serde(default = "french")]
    language: String,
    #[serde(default)]
    user_context: String,
}

fn french() -> String {
    "fr".to_owned()
}

async fn selected(
    db: &mut PgConnection,
    id: Uuid,
    owner: Option<i32>,
) -> Result<Option<(i32, bool)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT w.revision,EXISTS(SELECT FROM public.lab_work_items l WHERE l.work_id=w.id FOR SHARE)
         FROM public.work w WHERE w.id=$1 AND w.deleted_at IS NULL
           AND ($2::integer IS NULL OR EXISTS(
             SELECT FROM public.agents a WHERE a.id=w.agent_id AND a.user_id=$2 AND a.deleted_at IS NULL FOR SHARE))
         FOR SHARE OF w"
    ).bind(id).bind(owner).fetch_optional(db).await
}

pub(in crate::app::lab) async fn current(
    db: &mut PgConnection,
    (work, revision, owner): (Uuid, i32, Option<i32>),
) -> Result<bool, sqlx::Error> {
    Ok(selected(db, work, owner).await? == Some((revision, true)))
}

fn coverage(payload: &Value, truncated: bool) -> Evidence {
    let count = |items: &Value| items.as_array().map_or(0, |v| v.len() as i64);
    let work_count = 1 + count(&payload["related_work_items"]);
    let llm_call_count = count(&payload["llm_calls"]);
    let process_run_count = count(&payload["process_runs"]);
    let work = &payload["selected_work"];
    let result = &work["execution_result"];
    Evidence {
        work_count,
        llm_call_count,
        process_run_count,
        attempt_count: count(&payload["attempts"]),
        tool_call_count: payload["llm_calls"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| count(&c["tool_calls"]))
            .sum(),
        has_agent_configuration: payload["agent_configuration"].is_object(),
        has_final_result: matches!(work["status"].as_str(), Some("SUCCESS" | "ERROR"))
            || result.as_object().is_some_and(|o| !o.is_empty()),
        truncated: truncated
            || work_count >= 50
            || llm_call_count >= 200
            || process_run_count >= 100,
    }
}

pub(in crate::app::lab) async fn handle(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Result<Json<Request>, JsonRejection>,
) -> Result<Json<Diagnosis>, ApiError> {
    let (mut tx, owner) = edit_scope(&state, &actor, &headers).await?;
    let Json(input) = body.map_err(|_| invalid())?;
    let plan = prepare(&mut tx, id, owner, &actor, &state, &headers, input, None).await?;
    let (llm, effort) = runs::start::configuration::profile(&mut tx).await?;
    let model = runs::generation_model(&mut tx, llm, &headers).await?;
    tx.commit().await?;

    let start = Instant::now();
    let (output, cost) = worker::analyze_work(
        &state,
        &actor,
        &model,
        &effort,
        (id, plan.revision, owner),
        &plan.system,
        &plan.prompt,
        plan.schema,
        validate,
    )
    .await?;
    let prepared = plan.complete(output, cost, start);
    let (mut tx, owner) = edit_scope(&state, &actor, &headers).await?;
    let diagnosis = save(&mut tx, prepared, &model, actor.user.id, owner, &headers).await?;
    tx.commit().await?;
    Ok(Json(diagnosis))
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid work analysis request",
    )
}

fn changed(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        localized(
            headers,
            [
                "Work changed during analysis",
                "Le travail a changé pendant l’analyse",
                "分析期间工作已更改",
            ],
        ),
    )
}

fn validate(v: Value) -> Result<Value, String> {
    case_edit::validate_output(MECHANISM, v).map_err(|_| "Invalid work diagnosis".to_owned())
}

struct Plan {
    id: Uuid,
    owner: Option<i32>,
    revision: i32,
    language: String,
    evidence: Evidence,
    system: String,
    prompt: String,
    schema: &'static Value,
}

pub(in crate::app::lab) struct Prepared {
    id: Uuid,
    owner: Option<i32>,
    revision: i32,
    language: String,
    evidence: Evidence,
    output: Value,
    cost: f64,
    duration: f64,
}

impl Plan {
    fn complete(self, output: Value, cost: f64, start: Instant) -> Prepared {
        Prepared {
            id: self.id,
            owner: self.owner,
            revision: self.revision,
            language: self.language,
            evidence: self.evidence,
            output,
            cost,
            duration: start.elapsed().as_secs_f64(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn prepare(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    owner: Option<i32>,
    actor: &Actor,
    state: &AppState,
    headers: &HeaderMap,
    input: Request,
    expected: Option<i32>,
) -> Result<Plan, ApiError> {
    if !matches!(input.language.as_str(), "fr" | "en" | "zh")
        || input.user_context.chars().count() > 6000
        || input.user_context.contains('\0')
    {
        return Err(invalid());
    }
    let (revision, registered) = selected(tx, id, owner)
        .await?
        .ok_or_else(|| missing(headers, false))?;
    if !registered {
        return Err(missing(headers, true));
    }
    if expected.is_some_and(|v| v != revision) {
        return Err(changed(headers));
    }
    let mut payload = Box::pin(work_analysis(tx, id, owner, actor, state)).await?;

    payload["language"] = json!(input.language);
    payload["user_context"] = json!(input.user_context);
    let (prompt, truncated) = preview::analysis(&payload).map_err(|_| ApiError::internal())?;
    let evidence = coverage(&payload, truncated);
    let system = preview::system(MECHANISM, &Value::Null).ok_or_else(ApiError::internal)?;
    let schema = &REGISTRY
        .iter()
        .find(|item| item["key"] == MECHANISM)
        .ok_or_else(ApiError::internal)?["output_schema"];

    Ok(Plan {
        id,
        owner,
        revision,
        language: input.language,
        evidence,
        system,
        prompt,
        schema,
    })
}

async fn save(
    tx: &mut Transaction<'_, Postgres>,
    prepared: Prepared,
    model: &Value,
    user: i32,
    owner: Option<i32>,
    headers: &HeaderMap,
) -> Result<Diagnosis, ApiError> {
    let Prepared {
        id,
        owner: initial_owner,
        revision,
        language,
        evidence,
        output,
        cost,
        duration,
    } = prepared;
    // The dossier can include related Work owned by other users. A manager
    // who lost global visibility cannot publish a report from that dossier.
    if owner.is_some() && owner != initial_owner {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Work access changed"));
    }
    let (latest, registered) = selected(tx, id, owner)
        .await?
        .ok_or_else(|| missing(headers, false))?;
    if !registered {
        return Err(missing(headers, true));
    }
    if latest != revision {
        return Err(changed(headers));
    }
    let diagnosis=sqlx::query_as::<_,Diagnosis>(
        "INSERT INTO public.lab_work_diagnoses(id,work_id,work_revision,language,prompt_version,model,
          verdict,confidence,content,evidence_coverage,duration,cost,created_by)
         VALUES(gen_random_uuid(),$1,$2,$3,'work-diagnostic-v1',$4,$5,$6,$7,$8,$9,$10,$11)
         RETURNING id,work_id,work_revision,language,prompt_version,model,
            content,evidence_coverage AS evidence,duration,cost,created_at,created_by"
    ).bind(id).bind(revision).bind(language).bind(model["label"].as_str().ok_or_else(invalid)?)
     .bind(output["verdict"].as_str().ok_or_else(invalid)?).bind(output["confidence"].as_f64().ok_or_else(invalid)?)
     .bind(&output).bind(json!(evidence)).bind(duration).bind(cost).bind(user)
     .fetch_one(&mut **tx).await?;

    Ok(diagnosis)
}

async fn owner(tx: &mut Transaction<'_, Postgres>, user: i32) -> Result<Option<i32>, ApiError> {
    let global = crate::core::authorize::lock_any(tx, user, None, &["AGENT_MANAGE_ALL"]).await?;
    Ok((!global).then_some(user))
}

fn source(input: &Value) -> Result<(Uuid, i32), ApiError> {
    let id = serde_json::from_value(input["request"]["work_id"].clone()).map_err(|_| invalid())?;
    let revisions = &input["revisions"];
    if revisions["work_id"] != json!(id) {
        return Err(invalid());
    }
    let revision =
        serde_json::from_value(revisions["work_revision"].clone()).map_err(|_| invalid())?;
    Ok((id, revision))
}

pub(in crate::app::lab) async fn operation(
    state: &AppState,
    op: &Execution,
) -> Result<Prepared, ApiError> {
    let (id, revision) = source(&op.input)?;
    let input =
        serde_json::from_value(op.input["request"]["request"].clone()).map_err(|_| invalid())?;
    let mut tx = state.pool.begin().await?;
    crate::core::user::lock_account_sharing(&mut tx).await?;
    let owner = owner(&mut tx, op.user).await?;
    let actor = Actor {
        user: crate::core::user::profile(&mut *tx, op.user).await?,
        role_id: None,
        web_session: false,
        session_family: None,
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    };
    let plan = prepare(
        &mut tx,
        id,
        owner,
        &actor,
        state,
        &HeaderMap::new(),
        input,
        Some(revision),
    )
    .await?;
    tx.commit().await?;
    let start = Instant::now();
    let (output, cost) = structured_operation(
        state,
        op,
        MECHANISM,
        Subject::Work((id, revision, owner)),
        &op.input["reasoning_effort"],
        &plan.system,
        &plan.prompt,
        plan.schema,
        validate,
    )
    .await?;
    Ok(plan.complete(output, cost, start))
}

pub(in crate::app::lab) async fn publish_operation(
    tx: &mut Transaction<'_, Postgres>,
    op: &Execution,
    prepared: Prepared,
) -> Result<Value, ApiError> {
    if source(&op.input)? != (prepared.id, prepared.revision) {
        return Err(invalid());
    }
    let owner = owner(tx, op.user).await?;
    let diagnosis = save(tx, prepared, &op.model, op.user, owner, &HeaderMap::new()).await?;
    Ok(json!(diagnosis))
}
