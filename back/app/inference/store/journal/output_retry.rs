use crate::app::inference::work_calls::WorkCalls;
use crate::modules::Turns;
use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::app::{
    conversation::work_command::worker::is_preparation_operation,
    inference::{contracts::InferenceRequest, facade::ValidationRetry},
};

use super::{
    AIResult, CallAccounting, CallAdmission, InferenceState, InferenceStore, Lease, Operation,
    StoreError, database_now, finish_call_in, lock_open_call, request_limit,
    retry::{admit_retry, physical_calls, retry_predecessor},
    validate_admission, verify_lease,
};

const REJECTED_OUTPUT: &str = "structured_output_rejected";

/// Private evidence for one correction. The invalid candidate stays in memory.
#[derive(Clone)]
pub(crate) struct OutputRetryTicket {
    lease: Lease,
    rejected_call: Uuid,
    retry: ValidationRetry,
}

impl OutputRetryTicket {
    pub(crate) fn apply_to(&self, request: &mut InferenceRequest) {
        self.retry.clone().apply_to(request);
    }
}

pub(crate) enum OutputRetryDecision {
    Continue(OutputRetryTicket),
    RequestsExhausted(u64),
    RetriesExhausted(u64),
    Final,
}

#[derive(PartialEq, Eq)]
enum CorrectionAvailability {
    Allowed,
    RequestLimit(u64),
    RetryLimit(u64),
    Inactive,
}

impl InferenceStore {
    /// Close a correctable invalid output without publishing a logical result.
    pub(crate) async fn settle_output_rejection(
        &self,
        lease: &Lease,
        call_id: Uuid,
        result: &AIResult,
        mut accounting: CallAccounting,
        retry: ValidationRetry,
    ) -> Result<OutputRetryDecision, StoreError> {
        if result.success || result.structured_output.is_some() {
            return Ok(OutputRetryDecision::Final);
        }
        let mut transaction = self.pool.begin().await?;
        let (operation, _) = verify_lease(&mut transaction, lease).await?;
        let availability = output_retry_availability(&mut transaction, lease, &operation).await?;
        if availability == CorrectionAvailability::Inactive
            || lock_open_call(&mut transaction, Some(lease.attempt_id), call_id).await? != 1
        {
            return Ok(OutputRetryDecision::Final);
        }
        match availability {
            CorrectionAvailability::Allowed => {}
            CorrectionAvailability::RequestLimit(limit) => {
                return Ok(OutputRetryDecision::RequestsExhausted(limit));
            }
            CorrectionAvailability::RetryLimit(limit) => {
                return Ok(OutputRetryDecision::RetriesExhausted(limit));
            }
            CorrectionAvailability::Inactive => return Ok(OutputRetryDecision::Final),
        }
        let mut rejected = result.clone();
        rejected.prompt = operation.request["prompt"].as_str().unwrap_or("").into();
        rejected.system_prompt = operation.request["system_prompt"]
            .as_str()
            .unwrap_or("")
            .into();
        rejected.result.clear();
        rejected.messages.clear();
        rejected.tools_used.clear();
        rejected.metadata.clear();
        rejected.metadata.insert(
            "error".into(),
            json!("The provider returned an invalid structured result"),
        );
        rejected
            .metadata
            .insert("retry_kind".into(), json!(REJECTED_OUTPUT));
        accounting.finish_reason = Some(REJECTED_OUTPUT.into());
        finish_call_in(
            &mut transaction,
            Some(lease),
            call_id,
            &rejected,
            accounting,
            false,
        )
        .await?;
        transaction.commit().await?;
        Ok(OutputRetryDecision::Continue(OutputRetryTicket {
            lease: *lease,
            rejected_call: call_id,
            retry,
        }))
    }

    /// Admit the one correction tied to the previous physical validation receipt.
    pub(crate) async fn start_output_retry_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        ticket: &OutputRetryTicket,
        admission: &CallAdmission<'_>,
    ) -> Result<Uuid, StoreError> {
        if ticket.lease.inference_id != lease.inference_id
            || ticket.lease.attempt_id != lease.attempt_id
            || ticket.lease.token != lease.token
        {
            return Err(StoreError::LostLease);
        }
        let (operation, _) = verify_lease(transaction, lease).await?;
        if output_retry_availability(transaction, lease, &operation).await?
            != CorrectionAvailability::Allowed
        {
            return Err(StoreError::Conflict(
                "The inference no longer admits an output correction",
            ));
        }
        validate_admission(admission)?;
        let preceding = retry_predecessor(
            transaction,
            lease,
            ticket.rejected_call,
            REJECTED_OUTPUT,
            admission,
        )
        .await?;
        admit_retry(
            transaction,
            lease,
            &operation,
            admission,
            preceding,
            "output_retry_of",
            ticket.rejected_call,
        )
        .await
    }
}

async fn output_retry_availability(
    transaction: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    operation: &Operation,
) -> Result<CorrectionAvailability, StoreError> {
    let api_request = &operation.request["api_request"];
    if operation.status != InferenceState::Running
        || operation.deadline_expired(database_now(transaction).await?)
        || !api_request.is_object()
    {
        return Ok(CorrectionAvailability::Inactive);
    }
    let standalone = operation.request["origin"]["kind"] == "standalone"
        && operation.request["output"]["kind"] == "registered";
    let planning = operation.request["origin"]["kind"] == "work"
        && matches!(operation.request["purpose"].as_str(),Some("agent.planning"|"agent.planning_recovery"))
        && Turns::is_planning_operation(
            lease.inference_id,
            &operation.request,
            &operation.authority()?,
        );
    let work_preparation = operation.request["origin"]["kind"] == "conversation"
        && operation.request["purpose"] == "conversation.work_objective"
        && is_preparation_operation(
            lease.inference_id,
            &operation.request,
            &operation.authority()?,
        );
    if !standalone && !planning && !work_preparation {
        return Ok(CorrectionAvailability::Inactive);
    }
    let retry_limit = &api_request["output_retries"];
    let retry_limit = if retry_limit.is_null() {
        1
    } else {
        retry_limit.as_u64().unwrap_or(0)
    };
    let calls = physical_calls(transaction, lease).await?;
    Ok(if (calls.output_retries as u64) >= retry_limit {
        CorrectionAvailability::RetryLimit(retry_limit)
    } else if let Some(limit) =
        request_limit(&operation.request).filter(|&limit| calls.total as u64 >= limit)
    {
        CorrectionAvailability::RequestLimit(limit)
    } else {
        CorrectionAvailability::Allowed
    })
}
