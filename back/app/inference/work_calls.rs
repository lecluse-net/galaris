//! The journal asks the owner of the current attempt to authorize each physical call.
use crate::app::{
    inference::{
        contracts::{AIResult, InferenceError, InferenceRequest},
        store::{InferenceAuthority, InferenceStore},
        turns::Tx,
    },
    inference::tool_adapter::ToolReceipt,
};
use crate::core::crypto::Encryption;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

pub(crate) struct WorkCallScope {
    pub work_id: Uuid,
    pub work_attempt_id: Uuid,
    pub native_tools: Option<crate::app::inference::tool_adapter::Context>,
    pub agent_id: i32,
    pub lease_token: Uuid,
    pub output_validator: Option<crate::app::inference::facade::OutputValidator>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkDriver {
    Internal,
    ClaudeEmbedded,
}

/// Trusted scheduler state or a verified, scoped Claude credential.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkClaim {
    pub work_id: Uuid,
    pub attempt_id: Uuid,
    pub run_id: Uuid,
    pub agent_id: i32,
    pub model_id: i32,
    pub model_code: String,
    pub reasoning_effort: Option<String>,
    pub executor_profile_effort: Option<String>,
    pub request_limit: Option<u32>,
    pub driver: WorkDriver,
}

pub(crate) enum ToolWait {
    Approval(Uuid),
    Child(Uuid),
    Input(Uuid),
}

pub(crate) struct Lease {
    pub requester_user_id: Option<i32>,
    pub correlation_ref: String,
    pub lease_token: Uuid,
    pub request_limit: Option<u32>,
    pub lease_until: DateTime<Utc>,
}

pub(crate) type WorkModelSource = <crate::modules::Turns as WorkCalls>::Source;

pub(crate) trait WorkCalls {
    type Source: Clone + Eq;

    async fn admission_root(
        pool: &sqlx::PgPool,
        work: Uuid,
    ) -> Result<Option<(Uuid, Option<i32>)>, sqlx::Error>;
    async fn authorize_work_access(
        transaction: &mut Transaction<'_, Postgres>,
        claim: &WorkClaim,
        tools: bool,
    ) -> Result<Lease, InferenceError>;
    async fn model_source(
        pool: &PgPool,
        inference: Uuid,
        request: &InferenceRequest,
        authority: &InferenceAuthority,
    ) -> Result<Self::Source, InferenceError>;
    async fn check_model_lineage(
        tx: &mut Transaction<'_, Postgres>,
        work: Uuid,
        requester: i32,
    ) -> Result<(), InferenceError>;
    async fn authorize_call(
        transaction: &mut Transaction<'_, Postgres>,
        inference_id: Uuid,
        request: &InferenceRequest,
        authority: &InferenceAuthority,
    ) -> Result<WorkCallScope, InferenceError>;
    async fn authorize_profile_follow_up(
        transaction: &mut Transaction<'_, Postgres>,
        inference_id: Uuid,
        request: &InferenceRequest,
        authority: &InferenceAuthority,
    ) -> Result<WorkCallScope, InferenceError>;
    async fn check_in_flight(
        pool: &PgPool,
        inference_id: Uuid,
        request: &InferenceRequest,
        authority: &InferenceAuthority,
    ) -> Result<(), InferenceError>;
    async fn check_in_flight_in(
        transaction: &mut Transaction<'_, Postgres>,
        inference_id: Uuid,
        request: &InferenceRequest,
        authority: &InferenceAuthority,
    ) -> Result<(), InferenceError>;
    async fn record_outcome(
        store: &InferenceStore,
        transaction: &mut Transaction<'_, Postgres>,
        inference_id: Uuid,
        expected_lease_token: Uuid,
    ) -> Result<Option<AIResult>, InferenceError>;
    fn is_planning_operation(
        inference_id: Uuid,
        frozen: &Value,
        authority: &InferenceAuthority,
    ) -> bool;
    fn is_recoverable_operation(
        inference: Uuid,
        frozen: &Value,
        authority: &InferenceAuthority,
    ) -> bool;
    async fn check_generation(
        pool: &PgPool,
        inference: Uuid,
        request: &InferenceRequest,
        authority: &InferenceAuthority,
        call: Uuid,
    ) -> Result<bool, InferenceError>;
    async fn supervised_tools(
        tx: &mut Tx<'_>,
        work: Uuid,
        attempt: Uuid,
        run: Uuid,
        agent: i32,
        key: &Encryption,
    ) -> Result<Vec<ToolReceipt>, InferenceError>;
    async fn suspend_for_tool(
        tx: &mut Transaction<'_, Postgres>,
        inference: Uuid,
        wait: ToolWait,
        authority: &InferenceAuthority,
    ) -> Result<bool, InferenceError>;
}
