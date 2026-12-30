//! Editor inference shares the candidate evaluator and physical call journal.
//! It creates neither a benchmark nor a reusable scheduler lease.
use super::{RunClaim, candidate, inference};
use crate::{
    app::lab::datasets::{
        self, case_edit, cases,
        runs::{
            self, binding_model,
            start::{cases::resolve_input, configuration},
        },
    },
    core::{
        http::{ApiError, AppState},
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
use sqlx::PgConnection;
use uuid::Uuid;

mod access;
mod operation;
pub(super) use access::Request;
pub(in crate::app::lab) use access::Subject;
pub(in crate::app::lab) use operation::{
    expected_operation, publish_expected, structured_operation,
};

#[cfg(test)]
#[path = "../tests/worker/interactive/mod.rs"]
mod tests;

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Unable to generate a Lab result",
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::app::lab) struct Draft {
    input_data: Option<Value>,
}

fn claim(
    actor: &Actor,
    mechanism: &str,
    model: &Value,
    subject: Subject,
) -> Result<RunClaim, ApiError> {
    job_for(
        actor.user.id,
        mechanism,
        model,
        Request::new(actor, subject)?,
    )
}

fn job_for(
    user: i32,
    mechanism: &str,
    model: &Value,
    request: Request,
) -> Result<RunClaim, ApiError> {
    let model_id = model["id"]
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .ok_or_else(invalid)?;
    Ok(RunClaim {
        run_id: Uuid::new_v4(),
        token: Uuid::new_v4(),
        phase: request.subject.phase().to_owned(),
        mechanism: mechanism.to_owned(),
        created_by: Some(user),
        llm_id: Some(model_id),
        llm_snapshot: Some(model.clone()),
        interactive: Some(request),
        ..Default::default()
    })
}

pub(super) async fn profile_id(
    db: &mut PgConnection,
    mechanism: &str,
) -> Result<Option<i32>, ApiError> {
    use crate::app::llm::profile_selection::{lock_current_profile_id, lock_tier};
    let profile = lock_current_profile_id(db).await?;
    let tier = if mechanism == "goal_tracking" { "decision" } else { "high" };
    Ok(lock_tier(db, profile, tier).await?.0)
}

pub(in crate::app::lab) fn expected(
    state: State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Path<(String, Uuid)>,
    body: Result<Json<Draft>, JsonRejection>,
) -> futures_util::future::BoxFuture<'static, Result<Json<Value>, ApiError>> {
    Box::pin(expected_owned(state, actor, headers, path, body))
}

async fn expected_owned(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, case_id)): Path<(String, Uuid)>,
    body: Result<Json<Draft>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = datasets::access(&state, &actor, &headers, &mechanism, true).await?;
    let Json(draft) = body.map_err(|_| invalid())?;
    let (dataset, subject, saved) = load_case(&mut tx, &mechanism, case_id, &headers).await?;
    let (model, decision) = if mechanism == "dispatcher" {
        (
            runs::generation_model(&mut tx, None, &headers).await?,
            false,
        )
    } else {
        let id = profile_id(&mut tx, &mechanism).await?.ok_or_else(invalid)?;
        binding_model(&mut tx, id, &mechanism)
            .await?
            .ok_or_else(invalid)?
    };
    let mut job = claim(&actor, &mechanism, &model, subject.clone())?;
    prepare_expected(
        &mut tx,
        &mut job,
        case_id,
        &dataset,
        draft.input_data.unwrap_or(saved),
        decision,
        &headers,
    )
    .await?;
    tx.commit().await?;
    let result = evaluate_expected(&state, job).await?;
    let mut tx = datasets::access(&state, &actor, &headers, &mechanism, true).await?;
    if !subject.current(&mut tx, &mechanism).await? {
        return Err(cases::missing(&headers));
    }
    tx.commit().await?;
    Ok(Json(result))
}

async fn load_case(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    mechanism: &str,
    case_id: Uuid,
    headers: &HeaderMap,
) -> Result<(Value, Subject, Value), ApiError> {
    // Only the input is needed. Never load a source capture, an oracle or
    // an origin journal for a suggestion, including for a disabled case.
    let (dataset, revision, saved): (Value, i32, Value) = sqlx::query_as(concat!(
        "SELECT ", include_str!("../datasets/benchmark_inputs.sql"),
        ",c.revision,c.input_data FROM public.lab_evaluation_cases c
         JOIN public.lab_evaluation_datasets d ON d.id=c.dataset_id
         WHERE c.id=$1 AND d.mechanism=$2 AND c.deleted_at IS NULL AND d.deleted_at IS NULL
         FOR SHARE OF d,c"
    ))
    .bind(case_id)
    .bind(mechanism)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| cases::missing(headers))?;
    let subject = Subject::Expected {
        case_id,
        revision,
        dataset_id: serde_json::from_value(dataset["id"].clone()).map_err(|_| invalid())?,
        dataset_revision: serde_json::from_value(dataset["revision"].clone())
            .map_err(|_| invalid())?,
    };
    Ok((dataset, subject, saved))
}

async fn prepare_expected(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    job: &mut RunClaim,
    case_id: Uuid,
    dataset: &Value,
    input: Value,
    decision: bool,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let mechanism = &job.mechanism;
    let mut configuration = configuration::snapshot(tx, mechanism, dataset).await?;
    if decision
        && matches!(
            mechanism.as_str(),
            "topic_classification" | "memory_extraction"
        )
    {
        let id = configuration::generation_model(tx)
            .await?
            .ok_or_else(invalid)?;
        configuration["generation_llm_snapshot"] =
            runs::generation_model(tx, Some(id), headers).await?;
    }
    let mut snapshot = json!({"id":case_id,"input_data":input});
    resolve_input(
        mechanism,
        &dataset["parameters"],
        &configuration,
        &mut snapshot,
    )?;
    job.configuration_snapshot = configuration;
    job.case_snapshot = Some(snapshot);
    Ok(())
}

async fn evaluate_expected(state: &AppState, job: RunClaim) -> Result<Value, ApiError> {
    let mechanism = job.mechanism.clone();
    let model = job.llm_snapshot.clone().ok_or_else(invalid)?;
    let transport = state.clone();
    // The candidate evaluator, like the scheduler's LocalSet, can own
    // non-Send semantic callbacks. Construct and poll it on one thread.
    // Closing the HTTP receiver cancels pending steps, including retries.
    let (mut sender, receiver) = tokio::sync::oneshot::channel();
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        runtime.block_on(async move {
            let mut observations = json!({});
            tokio::select! {
                biased;
                _=sender.closed()=>{},
                _=transport.shutdown.cancelled()=>{},
                output=Box::pin(candidate::evaluate(&transport,&job,&mut observations))=>{
                    let _=sender.send(output);
                }
            }
        });
    });
    let result = receiver
        .await
        .map_err(|_| invalid())?
        .map_err(|_| invalid())?;
    let mut output = result.output.map_err(|_| invalid())?;
    if mechanism == "dispatcher" {
        output = case_edit::validate_output(&mechanism, output)?;
    }
    Ok(json!({"output":output,"llm":model,"cost":result.cost}))
}

#[allow(clippy::too_many_arguments)]
pub(in crate::app::lab) async fn generate(
    state: &AppState,
    actor: &Actor,
    mechanism: &str,
    model: &Value,
    source: Option<(Uuid, i32)>,
    system: &str,
    prompt: &str,
    schema: &Value,
    validate: impl Fn(Value) -> Result<Value, String>,
) -> Result<(Value, f64), ApiError> {
    let job = claim(actor, mechanism, model, Subject::Synthetic { source })?;
    let result = inference::structured_with(state, &job, system, prompt, schema, validate).await;
    if result.output.is_err() && source.is_some() {
        let mut db = state.pool.acquire().await?;
        if !job
            .interactive
            .as_ref()
            .ok_or_else(invalid)?
            .subject
            .current(&mut db, mechanism)
            .await?
        {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Lab source changed during generation",
            ));
        }
    }
    Ok((result.output.map_err(|_| invalid())?, result.cost))
}

#[allow(clippy::too_many_arguments)]
async fn structured(
    state: &AppState,
    actor: &Actor,
    mechanism: &str,
    model: &Value,
    effort: &Value,
    subject: Subject,
    system: &str,
    prompt: &str,
    schema: &Value,
    validate: impl Fn(Value) -> Result<Value, String>,
) -> Result<(Value, f64), ApiError> {
    let mut job = claim(actor, mechanism, model, subject)?;
    job.case_snapshot = Some(json!({"reasoning_effort":effort}));
    let result = inference::structured_with(state, &job, system, prompt, schema, validate).await;
    Ok((result.output.map_err(|_| invalid())?, result.cost))
}

#[allow(clippy::too_many_arguments)]
pub(in crate::app::lab) async fn analyze_work(
    state: &AppState,
    actor: &Actor,
    model: &Value,
    effort: &Value,
    source: (Uuid, i32, Option<i32>),
    system: &str,
    prompt: &str,
    schema: &Value,
    validate: impl Fn(Value) -> Result<Value, String>,
) -> Result<(Value, f64), ApiError> {
    structured(
        state,
        actor,
        "work_analysis",
        model,
        effort,
        Subject::Work(source),
        system,
        prompt,
        schema,
        validate,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(in crate::app::lab) async fn delegated_process(
    state: &AppState,
    user: i32,
    approval: Uuid,
    model: &Value,
    effort: &Value,
    source: (i32, i32, i32),
    system: &str,
    prompt: &str,
    schema: &Value,
    validate: impl Fn(Value) -> Result<Value, String>,
) -> Result<Value, ApiError> {
    let mut job = job_for(user, "process", model, Request::delegated(approval, source))?;
    job.case_snapshot = Some(json!({"reasoning_effort":effort}));
    inference::structured_with(state, &job, system, prompt, schema, validate)
        .await.output.map_err(|_| invalid())
}

#[allow(clippy::too_many_arguments)]
pub(in crate::app::lab) async fn generate_process(
    state: &AppState,
    actor: &Actor,
    model: &Value,
    effort: &Value,
    source: (i32, i32, i32),
    system: &str,
    prompt: &str,
    schema: &Value,
    validate: impl Fn(Value) -> Result<Value, String>,
) -> Result<(Value, f64), ApiError> {
    structured(
        state,
        actor,
        "process",
        model,
        effort,
        Subject::Process(source),
        system,
        prompt,
        schema,
        validate,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(in crate::app::lab) async fn analyze_run(
    state: &AppState,
    actor: &Actor,
    mechanism: &str,
    model: &Value,
    effort: &Value,
    source: (Uuid, String),
    system: &str,
    prompt: &str,
    schema: &Value,
    validate: impl Fn(Value) -> Result<Value, String>,
) -> Result<(Value, f64), ApiError> {
    structured(
        state,
        actor,
        mechanism,
        model,
        effort,
        Subject::Benchmark(source.0, source.1),
        system,
        prompt,
        schema,
        validate,
    )
    .await
}
