//! Deferred Lab calls use the model and reasoning effort frozen on admission.
//! The operation worker owns the final receipt and publication transaction.
use super::*;
use crate::app::lab::operations::Execution;

#[cfg(test)]
#[path = "../../tests/worker/interactive/operation/mod.rs"]
mod tests;

fn operation_job(op: &Execution, mechanism: &str, subject: Subject) -> Result<RunClaim, ApiError> {
    let action = match subject {
        Subject::Synthetic { .. } => "lab_dataset_generate",
        Subject::Expected { .. } => "lab_expected_generate",
        Subject::Work(_) => "lab_work_analyze",
        Subject::Benchmark(..) => "lab_run_analyze",
        Subject::Process(_) => return Err(invalid()),
    };
    if op.input["action"] != action
        || op.input["mechanism"] != mechanism
        || op.input["llm_id"] != op.model["id"]
        || op.input["binding"] != op.model["binding"]
    {
        return Err(invalid());
    }
    job_for(
        op.user,
        mechanism,
        &op.model,
        Request::operation(op.id, op.lease, subject),
    )
}

#[allow(clippy::too_many_arguments)]
pub(in crate::app::lab) async fn structured_operation(
    state: &AppState,
    op: &Execution,
    mechanism: &str,
    subject: Subject,
    effort: &Value,
    system: &str,
    prompt: &str,
    schema: &Value,
    validate: impl Fn(Value) -> Result<Value, String>,
) -> Result<(Value, f64), ApiError> {
    if effort != &op.input["reasoning_effort"] {
        return Err(invalid());
    }
    let mut job = operation_job(op, mechanism, subject)?;
    job.case_snapshot = Some(json!({"reasoning_effort":effort}));
    let result = inference::structured_with(state, &job, system, prompt, schema, validate).await;
    Ok((result.output.map_err(|_| invalid())?, result.cost))
}

pub(in crate::app::lab) async fn expected_operation(
    state: &AppState,
    op: &Execution,
) -> Result<Value, ApiError> {
    let mechanism = op.input["mechanism"].as_str().ok_or_else(invalid)?;
    let request = &op.input["request"];
    let frozen = &op.input["revisions"];
    let case = serde_json::from_value::<Uuid>(request["case_id"].clone()).map_err(|_| invalid())?;
    let draft: Draft = serde_json::from_value(request["request"].clone()).map_err(|_| invalid())?;
    let headers = HeaderMap::new();
    let mut tx = state.pool.begin().await?;
    let (dataset, subject, saved) = load_case(&mut tx, mechanism, case, &headers).await?;
    let Subject::Expected { revision, .. } = subject else {
        return Err(invalid());
    };
    if frozen["case_id"] != request["case_id"]
        || request["revision"] != revision
        || frozen["case_revision"] != revision
        || frozen["dataset_id"] != dataset["id"]
        || frozen["dataset_revision"] != dataset["revision"]
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Lab source changed during generation",
        ));
    }
    let mut job = operation_job(op, mechanism, subject)?;
    let id = job.llm_id.ok_or_else(invalid)?;
    let (_, decision) = binding_model(&mut tx, id, mechanism)
        .await?
        .ok_or_else(invalid)?;
    prepare_expected(
        &mut tx,
        &mut job,
        case,
        &dataset,
        draft.input_data.unwrap_or(saved),
        decision,
        &headers,
    )
    .await?;
    // A hybrid evaluator must not introduce another billable model after
    // the operation's single-model approval.
    let generation = &job.configuration_snapshot["generation_llm_snapshot"];
    if !generation.is_null() && generation["id"] != id {
        return Err(invalid());
    }
    job.case_snapshot.as_mut().ok_or_else(invalid)?["reasoning_effort"] =
        op.input["reasoning_effort"].clone();
    tx.commit().await?;
    evaluate_expected(state, job).await
}

/// Take fresh source locks inside the same transaction that publishes the
/// result. A reply can arrive after the case or its dataset has changed.
pub(in crate::app::lab) async fn publish_expected(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    op: &Execution,
    output: Value,
) -> Result<Value, ApiError> {
    let mechanism = op.input["mechanism"].as_str().ok_or_else(invalid)?;
    let frozen = &op.input["revisions"];
    let subject = Subject::Expected {
        case_id: serde_json::from_value(frozen["case_id"].clone()).map_err(|_| invalid())?,
        revision: serde_json::from_value(frozen["case_revision"].clone()).map_err(|_| invalid())?,
        dataset_id: serde_json::from_value(frozen["dataset_id"].clone()).map_err(|_| invalid())?,
        dataset_revision: serde_json::from_value(frozen["dataset_revision"].clone())
            .map_err(|_| invalid())?,
    };
    if !subject.current(tx, mechanism).await? {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Lab source changed during generation",
        ));
    }
    Ok(output)
}
