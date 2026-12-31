//! Live attempt authorization for the physical call journal.
use super::{execution, inference};
use crate::app::inference::work_calls::{Lease, ToolWait, WorkCallScope, WorkCalls, WorkClaim};
use crate::app::{
    inference::{
        contracts::{AIResult, InferenceError, InferenceRequest},
        store::{InferenceAuthority, InferenceStore},
        turns::Tx,
    },
    mcp::native::ToolReceipt,
};
use crate::core::crypto::Encryption;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

impl WorkCalls for crate::app::orchestration::turns::Turns {
    type Source = execution::WorkModelSource;

    async fn admission_root(
        pool: &sqlx::PgPool,
        work: Uuid,
    ) -> Result<Option<(Uuid, Option<i32>)>, sqlx::Error> {
        inference::admission_root(pool, work).await
    }
    async fn authorize_work_access(
        transaction: &mut Transaction<'_, Postgres>,
        claim: &WorkClaim,
        tools: bool,
    ) -> Result<Lease, InferenceError> {
        let grant = inference::authorize_work_access(transaction, claim, tools).await?;
        Ok(Lease {
            requester_user_id: grant.requester_user_id,
            correlation_ref: grant.correlation_ref,
            lease_token: grant.lease_token,
            request_limit: grant.request_limit,
            lease_until: grant.lease_until,
        })
    }
    async fn model_source(
        pool: &PgPool,
        inference: Uuid,
        request: &InferenceRequest,
        authority: &InferenceAuthority,
    ) -> Result<Self::Source, InferenceError> {
        execution::model_source(pool, inference, request, authority).await
    }
    async fn check_model_lineage(
        tx: &mut Transaction<'_, Postgres>,
        work: Uuid,
        requester: i32,
    ) -> Result<(), InferenceError> {
        execution::check_model_lineage(tx, work, requester).await
    }
    async fn authorize_call(
        transaction: &mut Transaction<'_, Postgres>,
        inference_id: Uuid,
        request: &InferenceRequest,
        authority: &InferenceAuthority,
    ) -> Result<WorkCallScope, InferenceError> {
        execution::authorize_call(transaction, inference_id, request, authority).await
    }
    async fn authorize_profile_follow_up(
        transaction: &mut Transaction<'_, Postgres>,
        inference_id: Uuid,
        request: &InferenceRequest,
        authority: &InferenceAuthority,
    ) -> Result<WorkCallScope, InferenceError> {
        execution::authorize_profile_follow_up(transaction, inference_id, request, authority).await
    }
    async fn check_in_flight(
        pool: &PgPool,
        inference_id: Uuid,
        request: &InferenceRequest,
        authority: &InferenceAuthority,
    ) -> Result<(), InferenceError> {
        execution::check_in_flight(pool, inference_id, request, authority).await
    }
    async fn check_in_flight_in(
        transaction: &mut Transaction<'_, Postgres>,
        inference_id: Uuid,
        request: &InferenceRequest,
        authority: &InferenceAuthority,
    ) -> Result<(), InferenceError> {
        execution::check_in_flight_in(transaction, inference_id, request, authority).await
    }
    async fn record_outcome(
        store: &InferenceStore,
        transaction: &mut Transaction<'_, Postgres>,
        inference_id: Uuid,
        expected_lease_token: Uuid,
    ) -> Result<Option<AIResult>, InferenceError> {
        execution::record_outcome(store, transaction, inference_id, expected_lease_token).await
    }
    fn is_planning_operation(
        inference_id: Uuid,
        frozen: &Value,
        authority: &InferenceAuthority,
    ) -> bool {
        execution::is_planning_operation(inference_id, frozen, authority)
    }
    fn is_recoverable_operation(
        inference: Uuid,
        frozen: &Value,
        authority: &InferenceAuthority,
    ) -> bool {
        execution::is_recoverable_operation(inference, frozen, authority)
    }
    async fn check_generation(
        pool: &PgPool,
        inference: Uuid,
        request: &InferenceRequest,
        authority: &InferenceAuthority,
        call: Uuid,
    ) -> Result<bool, InferenceError> {
        execution::check_generation(pool, inference, request, authority, call).await
    }
    async fn supervised_tools(
        tx: &mut Tx<'_>,
        work: Uuid,
        attempt: Uuid,
        run: Uuid,
        agent: i32,
        key: &Encryption,
    ) -> Result<Vec<ToolReceipt>, InferenceError> {
        execution::checkpoint::supervised_tools(tx, work, attempt, run, agent, key).await
    }
    async fn suspend_for_tool(
        tx: &mut Transaction<'_, Postgres>,
        inference: Uuid,
        wait: ToolWait,
        authority: &InferenceAuthority,
    ) -> Result<bool, InferenceError> {
        execution::suspend_for_tool(tx, inference, wait, authority).await
    }
}
