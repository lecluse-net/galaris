//! Close only the interrupted generation, keeping the inference and Work
//! attempt open. A replacement must pass ordinary physical admission again.
use crate::app::inference::work_calls::WorkCalls;
use crate::modules::Turns;
use super::*;

const REASON: &str = "manual_call_recovery";

fn eligible(lease: &Lease, operation: &Operation) -> Result<bool, StoreError> {
    Ok(operation.status == InferenceState::Running
        && Turns::is_recoverable_operation(
            lease.inference_id,
            &operation.request,
            &operation.authority()?,
        ))
}

impl InferenceStore {
    pub(crate) async fn settle_work_interruption(
        &self,
        lease: &Lease,
        call: Uuid,
        result: &AIResult,
        mut accounting: CallAccounting,
    ) -> Result<bool, StoreError> {
        let mut tx = self.pool.begin().await?;
        let (operation, _) = verify_lease(&mut tx, lease).await?;
        if result.success
            || !eligible(lease, &operation)?
            || operation.deadline_expired(database_now(&mut tx).await?)
        {
            return Ok(false);
        }
        let mut interrupted = result.clone();
        interrupted
            .metadata
            .insert("retry_kind".into(), json!(REASON));
        accounting.finish_reason = Some(REASON.into());
        finish_call_in(&mut tx, Some(lease), call, &interrupted, accounting, true).await?;
        tx.commit().await?;
        Ok(true)
    }

    pub(crate) async fn start_work_recovery_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        call: Uuid,
        admission: &CallAdmission<'_>,
    ) -> Result<Uuid, StoreError> {
        let (operation, _) = verify_lease(tx, lease).await?;
        if !eligible(lease, &operation)?
            || operation.deadline_expired(database_now(tx).await?)
            || admission.work_id.is_none()
            || admission.work_attempt_id.is_none()
            || admission.purpose != "agent.exec"
            || admission.codex.is_some_and(|proof| proof.work_source().is_none())
        {
            return Err(StoreError::Conflict(
                "The Work generation is no longer recoverable",
            ));
        }
        validate_admission(admission)?;
        let prior = retry::retry_predecessor(tx, lease, call, REASON, admission).await?;
        retry::admit_retry(
            tx,
            lease,
            &operation,
            admission,
            prior,
            "manual_recovery_of",
            call,
        )
        .await
    }
}
