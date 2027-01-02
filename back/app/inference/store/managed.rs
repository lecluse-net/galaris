//! An independently operated endpoint owns its model, in-flight request and
//! continuation. Mirror the owner's committed send and settlement here without
//! creating a second provider lease, queue consumer or physical billing row.
use super::*;

pub(crate) fn is_managed(authority: &InferenceAuthority) -> bool {
    let Some(proof) = &authority.origin_claim else {
        return false;
    };
    if !authority.manual_driver
        || authority.authenticated_direct
        || authority.scheduled_worker.is_some()
        || authority.profile_fallback.is_some()
    {
        return false;
    }
    let claim = match authority.source_kind.as_deref() {
        Some("work") => &proof["claim"],
        Some("conversation") if proof["kind"] == "deep" => proof,
        _ => return false,
    };
    claim["driver"] == super::super::source_requests::sources().external_driver && claim.get("model_id") == Some(&Value::Null)
}

async fn locked(
    db: &mut PgConnection,
    run: Uuid,
) -> Result<Option<(Operation, Attempt)>, StoreError> {
    let (operation, attempt) = match lock_control(db, run).await {
        // A send committed before the migration has only its owner's receipt.
        Err(StoreError::NotFound) => return Ok(None),
        pair => pair?,
    };
    if !is_managed(&operation.authority()?)
        || operation.request.get("llm_id") != Some(&Value::Null)
        || operation.request["execution"]["level"] != "agent_run"
        || !operation.request["run_file"].is_string()
    {
        return Err(StoreError::Conflict("Unexpected managed execution owner"));
    }
    Ok(Some((operation, attempt)))
}

async fn transition(
    db: &mut PgConnection,
    id: Uuid,
    state: InferenceState,
) -> Result<(), StoreError> {
    sqlx::query("UPDATE llm_inferences SET status=$2,revision=revision+1 WHERE id=$1")
        .bind(id)
        .bind(state)
        .execute(&mut *db)
        .await?;
    record_control(db, id).await?;
    notify_changed(db, id).await
}

/// Called with the domain rows locked, in the same transaction as the send
/// marker. Reconnecting to an existing actor never restarts its generation.
/// On false the owner must close its job and commit the storage failure.
pub(crate) async fn start(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
) -> Result<bool, StoreError> {
    let Some((op, attempt)) = locked(tx, run).await? else {
        return Ok(true);
    };
    match (op.status, attempt.status) {
        (InferenceState::Running, InferenceState::Running) => return Ok(true),
        (InferenceState::Queued, InferenceState::Queued) => {
            if hydrate_input(run, op.request.clone()).await.is_err() {
                execution::fail_storage(tx, &op, &attempt).await?;
                return Ok(false);
            }
            sqlx::query("UPDATE llm_inference_attempts SET status='running',started_at=clock_timestamp() WHERE id=$1")
                .bind(attempt.id).execute(&mut **tx).await?;
        }
        (InferenceState::Paused, InferenceState::Running) => (),
        _ => return Err(StoreError::LostLease),
    }
    transition(tx, run, InferenceState::Running).await?;
    Ok(true)
}

/// A parked remote actor retains its physical attempt. The owner controls
/// authorizations and child jobs, and alone can release this hold.
pub(crate) async fn park(tx: &mut Transaction<'_, Postgres>, run: Uuid) -> Result<(), StoreError> {
    let Some((op, attempt)) = locked(tx, run).await? else {
        return Ok(());
    };
    if op.status == InferenceState::Paused {
        return Ok(());
    }
    if op.status != InferenceState::Running || attempt.status != InferenceState::Running {
        return Err(StoreError::LostLease);
    }
    transition(tx, run, InferenceState::Paused).await
}

/// Only pass an answer after the owner's final publication check. A late
/// answer following revocation must never replace a committed conclusion.
pub(crate) async fn finish(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    answer: Option<&AIResult>,
) -> Result<(), StoreError> {
    settle(tx, run, answer, false).await
}

pub(crate) async fn cancel(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
) -> Result<(), StoreError> {
    settle(tx, run, None, true).await
}

async fn settle(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    answer: Option<&AIResult>,
    cancelled: bool,
) -> Result<(), StoreError> {
    let Some((mut op, attempt)) = locked(tx, run).await? else {
        return Ok(());
    };
    if attempt.status.is_terminal() {
        return Ok(());
    }
    op.request = match hydrate_input(run, op.request.clone()).await {
        Ok(input) => input,
        Err(_) => return execution::fail_storage(tx, &op, &attempt).await,
    };
    let (payload, status) = match answer {
        Some(result)
            if attempt.status == InferenceState::Running
                && op.status != InferenceState::Stopping =>
        {
            (
                result_payload(result)?,
                if result.success {
                    InferenceState::Completed
                } else {
                    InferenceState::Failed
                },
            )
        }
        _ => (
            partial_result(&op.request, "No authorized endpoint result"),
            if cancelled || op.status == InferenceState::Stopping {
                InferenceState::Stopped
            } else {
                InferenceState::Failed
            },
        ),
    };
    finish_attempt(tx, &op, &attempt, payload, status).await
}
