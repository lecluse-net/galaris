//! PostgreSQL ownership, attempts and commands for native inference.

use std::{collections::HashSet, error::Error, fmt};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::contracts::{AIMessage, AIResult, AgentAttempt, InferenceError, Producer};

mod historical;
pub(super) use historical::legacy_connection_denial;
pub(crate) mod managed;
pub(crate) mod approvals;
pub(crate) mod profile_controls;
pub(crate) mod files;
mod execution;
pub(crate) mod observation;
pub(crate) mod tool_journal;
pub(super) mod supervision;
mod conversation_calls;
pub(crate) use conversation_calls::{
    DeepToolOutcome, conversation_calls, propose_deep_tools, require_deep_tool, retire_conversation_calls, settle_deep_tools,
};
mod result_wait;
pub(crate) use result_wait::{Changes, result_wakeup};
pub(crate) mod stream;
pub(crate) use execution::{compact_request, hydrate_input, hydrate_result, record_control};
pub(super) use execution::proxy_media;
mod journal;
pub(crate) use journal::{GatewayFallback, check_gateway_attempt, hydrate_trace, hydrate_traces, trace_references};
mod projected_prompt;
pub(crate) use journal::specialist;
pub(crate) use journal::voice::cancel_voice_calls_in;
pub(crate) use journal::{
    CallAccounting, CallAdmission, DecisionTrace, DecisionUnavailableReason, DetachedCall,
    NativeCodexFollowup, OutputRetryDecision, OutputRetryTicket, ProfileFallbackReason, account_run_calls, usage_for_calls,
};
#[cfg(test)]
#[path = "tests/store/mod.rs"]
mod tests;

const LEASE_SECONDS: i32 = 30;
pub(super) const CONNECTION_FALLBACK_REASON: &str = "primary model connection unavailable";
pub(super) const PRIORITY_AGE_SECONDS: i32 = 30;
pub(crate) const REQUEST_VERSION: &str = "galaris.rust-inference-request/v1";
pub(crate) const CHANGES_CHANNEL: &str = "galaris_inference_changed";

#[derive(Debug)]
pub(crate) enum StoreError {
    Database(sqlx::Error),
    Admission(super::model_admission::AdmissionError),
    NotFound,
    LostLease,
    Conflict(&'static str),
    InvalidRequest(&'static str),
}

impl fmt::Display for StoreError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(error) => {
                let error = error.as_database_error().and_then(|error| error.code());
                write!(
                    out,
                    "Inference storage failed (SQLSTATE {})",
                    error.as_deref().unwrap_or("unknown")
                )
            }
            Self::Admission(error) => fmt::Display::fmt(&error.inference_error(), out),
            Self::NotFound => out.write_str("Inference or attempt not found"),
            Self::LostLease => out.write_str("This inference attempt no longer owns execution"),
            Self::Conflict(message) | Self::InvalidRequest(message) => out.write_str(message),
        }
    }
}

impl Error for StoreError {}

impl StoreError {
    pub(crate) fn storage() -> Self {
        Self::Admission(super::model_admission::AdmissionError::Inference(
            crate::app::inference::contracts::InferenceError::Storage,
        ))
    }
}

impl From<sqlx::Error> for StoreError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub(crate) enum InferenceState {
    Prepared,
    Queued,
    Running,
    Pausing,
    Stopping,
    Paused,
    Stopped,
    Completed,
    Failed,
    Interrupted,
}

impl InferenceState {
    pub(crate) fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Paused | Self::Stopped | Self::Completed | Self::Failed | Self::Interrupted
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub(crate) enum InferenceAction {
    Start,
    Pause,
    Stop,
    Resume,
    Replay,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct InferenceAuthority {
    pub requester_user_id: Option<i32>,
    pub source_kind: Option<String>,
    pub source_id: Option<String>,
    pub messenger_origin: bool,
    pub api_token_label: Option<String>,
    /// Proof set by the authenticated standalone API, never by its request body.
    #[serde(skip_serializing_if = "is_false")]
    pub authenticated_direct: bool,
    #[serde(skip_serializing_if="Option::is_none")]
    // Keep the persisted key for Work records written before Deep used the same gateway.
    pub work_gateway: Option<crate::app::services::runtime_grants::RuntimeGateway>,
    /// Authenticated inline image, sealed for this user and exact model.
    #[serde(skip_serializing_if="Option::is_none")]
    pub sealed_proxy_image:Option<String>,
    /// Opaque server-owned proof for revalidating a Work, round or Deep lease.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_claim: Option<Value>,
    /// The authorized profile route frozen before queuing the request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_fallback: Option<crate::app::llm::profile_selection::FallbackModel>,
    /// The primary connection was denied before transport. Resume on the frozen alternate.
    #[serde(alias = "subscription_fallback_prepared", skip_serializing_if = "is_false")]
    pub connection_fallback_prepared: bool,
    /// The exact Messenger input frozen for a source-owned conversation round.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_input_id: Option<Uuid>,
    /// Ordered, distinct Messenger inputs of a continuation after a pause.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conversation_input_ids: Vec<Uuid>,
    /// Native Chat participant decision for this attempt. Older admissions omit it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_direct_pair: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_image: Option<crate::app::messenger::native_input::ConversationImage>,
    /// Source-owned drivers claim explicitly and publish their own trace.
    #[serde(skip_serializing_if = "is_false")]
    pub manual_driver: bool,
    /// Only a worker for this server-selected driver may poll the manual queue.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_worker: Option<String>,
}

impl InferenceAuthority {
    pub(crate) fn matches_conversation_inputs(&self, inputs: &[Uuid]) -> bool {
        match inputs {
            [id] => {
                self.conversation_input_id == Some(*id) && self.conversation_input_ids.is_empty()
            }
            _ => self.conversation_input_id.is_none() && self.conversation_input_ids == inputs,
        }
    }

    pub(crate) fn has_conversation_inputs(&self) -> bool {
        self.conversation_input_id.is_some() || !self.conversation_input_ids.is_empty()
    }

    pub(super) fn native_work_claim(&self) -> Option<&Value> {
        if self.authenticated_direct || self.manual_driver || self.messenger_origin
            || self.scheduled_worker.is_some() || self.has_conversation_inputs()
            || self.source_kind.as_deref() != Some("work")
        {
            return None;
        }
        let proof = self.origin_claim.as_ref()?;
        let claim = &proof["claim"];
        (claim["driver"] == "internal" && claim["work_id"].as_str()? == self.source_id.as_deref()?)
            .then_some(proof)
    }

    pub(super) fn native_objective_claim(&self) -> Option<&Value> {
        if self.authenticated_direct || self.manual_driver || self.messenger_origin
            || self.scheduled_worker.is_some() || self.conversation_input_id.is_none()
            || self.source_kind.as_deref() != Some("conversation")
        {
            return None;
        }
        let seal = self.origin_claim.as_ref()?;
        (seal["kind"] == "work_objective").then_some(&seal["round"])
    }

    pub(super) fn native_chat_claim(&self) -> Option<&Value> {
        if self.authenticated_direct
            || self.manual_driver
            || self.scheduled_worker.is_some()
            || !self.has_conversation_inputs()
            || self.source_kind.as_deref() != Some("conversation")
        {
            return None;
        }
        self.origin_claim
            .as_ref()
            .filter(|claim| claim["kind"] == "round")
    }

    fn image_source_is_native(
        &self,
        image: &crate::app::messenger::native_input::ConversationImage,
    ) -> bool {
        if self.requester_user_id.is_none()
            || image.message_id.is_nil()
            || image.binding.file_id.is_nil()
            || image.binding.role_id <= 0
        {
            return false;
        }
        if self.native_chat_claim().is_some() {
            return self
                .conversation_input_id
                .into_iter()
                .chain(self.conversation_input_ids.iter().copied())
                .any(|id| id == image.message_id);
        }
        self.manual_driver
            && self.scheduled_worker.as_deref() == Some("native-claude-deep")
            && self.source_kind.as_deref() == Some("conversation")
            && self.origin_claim.as_ref().is_some_and(|claim| {
                claim["kind"] == "deep" && claim["driver"] == "claude_embedded"
            })
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Lease {
    pub inference_id: Uuid,
    pub attempt_id: Uuid,
    pub token: Uuid,
}

pub(crate) struct Claim {
    pub lease: Lease,
    pub request: Value,
    pub authority: InferenceAuthority,
    pub deadline_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExecutionControl {
    Running,
    Pause,
    Stop,
    Expired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, FromRow)]
pub(crate) struct PendingInference {
    pub id: Uuid,
    pub interactive: bool,
    pub nested: bool,
}

#[derive(Debug, Serialize, FromRow)]
pub(crate) struct AttemptSnapshot {
    pub id: Uuid,
    pub number: i32,
    pub status: InferenceState,
    pub call_ids: Vec<Uuid>,
    #[serde(serialize_with = "crate::core::http::optional_timestamp")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "crate::core::http::optional_timestamp")]
    pub completed_at: Option<DateTime<Utc>>,
    pub result: Option<Value>,
}

#[derive(Debug, Serialize)]
pub(crate) struct InferenceSnapshot {
    pub id: Uuid,
    pub replay_of_id: Option<Uuid>,
    pub status: InferenceState,
    pub request: Value,
    pub attempts: Vec<AttemptSnapshot>,
    pub cost: f64,
    pub revision: i32,
    #[serde(serialize_with = "crate::core::http::optional_timestamp")]
    pub deadline_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, FromRow)]
pub(crate) struct CommandReceipt {
    pub id: Uuid,
    pub inference_id: Uuid,
    pub attempt_id: Uuid,
    pub action: InferenceAction,
    pub expected_revision: Option<i32>,
    pub applied_at: Option<DateTime<Utc>>,
    pub replay_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub(crate) struct InferenceEvent {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub producer: Option<Producer>,
    pub inference_id: Uuid,
    pub attempt_id: Uuid,
    pub sequence: i32,
    #[serde(flatten)]
    pub data: EventData,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum EventData {
    Message { call_id: Uuid, message: Value },
    Result { result: Value },
}

#[derive(Debug)]
pub(crate) struct EventBatch {
    pub state: InferenceState,
    pub events: Vec<InferenceEvent>,
}

#[derive(Clone)]
pub(crate) struct InferenceStore {
    pool: PgPool,
    direct_only: bool,
}

// A stream can disappear while PostgreSQL is acknowledging BEGIN. SQLx 0.8
// records the transaction depth only after that reply, so dropping the future
// in between can return an open transaction to the next borrower.
struct SnapshotConnection {
    connection: sqlx::pool::PoolConnection<Postgres>,
    opening: bool,
}

impl SnapshotConnection {
    async fn acquire(pool: &PgPool) -> Result<Self, sqlx::Error> {
        Ok(Self {
            connection: pool.acquire().await?,
            opening: false,
        })
    }

    async fn begin(&mut self) -> Result<Transaction<'_, Postgres>, sqlx::Error> {
        use sqlx::Connection;

        self.opening = true;
        let transaction = self
            .connection
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .await?;
        self.opening = false;
        Ok(transaction)
    }
}

impl Drop for SnapshotConnection {
    fn drop(&mut self) {
        if self.opening {
            self.connection.close_on_drop();
        }
    }
}

#[derive(FromRow)]
struct Operation {
    id: Uuid,
    replay_of_id: Option<Uuid>,
    request: Value,
    authority: Value,
    requester_user_id: Option<i32>,
    status: InferenceState,
    revision: i32,
    generation: i32,
    deadline_at: Option<DateTime<Utc>>,
}

fn is_legacy_direct(operation: &Operation, autonomous: bool) -> bool {
    (matches!(
        operation.request["schema_version"].as_str(),
        Some("galaris.text-inference-request/v1" | "galaris.structured-inference-request/v1")
    ) || (autonomous && historical::public_protocol(&operation.request))) && operation.requester_user_id.is_some_and(|id| id > 0 && operation.authority["requester_user_id"] == id)
        && operation.authority["source_kind"].is_null()
        && operation.authority["source_id"].is_null()
        && operation.authority["messenger_origin"] != true
        && operation.authority["origin_claim"].is_null()
        && operation.authority["work_gateway"].is_null()
        && ["work_id","work_attempt_id","agent_run_id","conversation_round_id","process_run_id",
            "deep_session_id","deep_submission_id","origin","authority"]
            .iter().all(|key| operation.request[*key].is_null())
}

impl Operation {
    fn agent_attempt(&self, attempt_id: Uuid) -> Option<AgentAttempt> {
        // A caller-supplied purpose alone never creates an agent parent.
        if !self.authority["origin_claim"].is_object() {
            return None;
        }
        let binding = (
            self.authority["source_kind"].as_str()?,
            self.request["origin"]["kind"].as_str()?,
            self.request["purpose"].as_str()?,
        );
        match binding {
            ("work", "work" | "task", "agent.exec")
            | ("conversation", "conversation", "conversation.text")
            | ("conversation", "deep", "conversation.deep") => Some(AgentAttempt {
                call_id: self.request["run_id"].as_str()?.parse().ok()?,
                attempt_id,
            }),
            _ => None,
        }
    }

    fn authority(&self) -> Result<InferenceAuthority, StoreError> {
        decode_authority(self.authority.clone(), self.requester_user_id)
    }

    fn deadline_expired(&self, now: DateTime<Utc>) -> bool {
        self.deadline_at.is_some_and(|deadline| deadline <= now)
    }

    fn manually_driven(&self) -> bool {
        self.authority["manual_driver"].as_bool().unwrap_or(false)
    }
}

fn decode_authority(
    value: Value,
    requester: Option<i32>,
) -> Result<InferenceAuthority, StoreError> {
    let authority: InferenceAuthority = serde_json::from_value(value)
        .map_err(|_| StoreError::InvalidRequest("Invalid stored inference authority"))?;
    if requester != authority.requester_user_id {
        return Err(StoreError::InvalidRequest(
            "Stored inference owner is inconsistent",
        ));
    }
    Ok(authority)
}

#[derive(FromRow)]
struct Attempt {
    id: Uuid,
    status: InferenceState,
    lease_token: Option<Uuid>,
    lease_expires_at: Option<DateTime<Utc>>,
    locked_at: DateTime<Utc>,
}

const OPERATION: &str = "SELECT id, replay_of_id, request, authority, requester_user_id, \
    status::text, revision, generation, deadline_at FROM llm_inferences WHERE id = $1";
const RECEIPT: &str = "SELECT id, inference_id, attempt_id, action::text, expected_revision, \
    applied_at, replay_id FROM llm_inference_commands WHERE id = $1";
const STATUS: &str = "SELECT status::text FROM public.llm_inferences WHERE id=$1";

impl InferenceStore {
    /// Waiting on an operation must not fetch its inputs or output.
    pub(crate) async fn status(&self, id: Uuid) -> Result<InferenceState, sqlx::Error> {
        sqlx::query_scalar(STATUS)
            .bind(id)
            .fetch_one(&self.pool)
            .await
    }

    pub(crate) async fn status_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
    ) -> Result<InferenceState, StoreError> {
        sqlx::query_scalar(STATUS)
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(StoreError::NotFound)
    }

    pub(crate) async fn restart_input_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
    ) -> Result<(Value, InferenceAuthority), StoreError> {
        let operation = load_operation(tx, id).await?;
        let authority = operation.authority()?;
        Ok((operation.request, authority))
    }

    /// Scheduling a manual producer needs its frozen input only while queued.
    pub(crate) async fn queued_request_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
    ) -> Result<Option<Value>, StoreError> {
        let request = sqlx::query_scalar::<_, Option<Value>>(
            "SELECT CASE WHEN status='queued' THEN request END FROM public.llm_inferences WHERE id=$1",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(StoreError::NotFound)?;
        match request {
            Some(request) => hydrate_input(id, request).await.map(Some),
            None => Ok(None),
        }
    }

    pub(crate) async fn begin_admission(&self) -> Result<Transaction<'static, Postgres>, StoreError> {
        Ok(self.pool.begin().await?)
    }

    pub(crate) fn new(pool: PgPool) -> Self {
        Self { pool, direct_only: false }
    }

    /// Pilot workers may claim only authenticated human requests. Managed
    /// agent runs and legacy requests stay with the runtime that issued them.
    #[cfg(test)]
    pub(super) fn for_pilot(pool: PgPool) -> Self {
        Self { pool, direct_only: true }
    }

    fn owns(&self, operation: &Operation) -> bool {
        operation.request["schema_version"].as_str() == Some(REQUEST_VERSION)
            // External profiles have a source-owned lease and no local
            // model. Their owner alone may decide whether to restart.
            && !(operation.manually_driven()
                && operation.request.get("run_file").is_some()
                && operation.request.get("llm_id") == Some(&Value::Null))
            && (!self.direct_only || (operation.authority["authenticated_direct"] == true
                && operation.authority["work_gateway"].is_null()
                && operation.authority["origin_claim"].is_null()
                && operation.authority["source_kind"].is_null()
                && operation.authority["manual_driver"] != true))
    }

    // Historical rows are still readable. Only migration fixtures may
    // create new inferences containing the entire request in PostgreSQL.
    #[cfg(test)]
    pub(crate) async fn create(
        &self,
        id: Uuid,
        request: &Value,
        authority: &InferenceAuthority,
        prepared: bool,
    ) -> Result<Uuid, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let id = self
            .create_in(&mut transaction, id, request, authority, prepared)
            .await?;
        transaction.commit().await?;
        Ok(id)
    }

    #[cfg(test)]
    pub(crate) async fn create_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        id: Uuid,
        request: &Value,
        authority: &InferenceAuthority,
        prepared: bool,
    ) -> Result<Uuid, StoreError> {
        self.create_in_with_deadline(transaction, id, request, authority, prepared, None)
            .await
    }

    #[cfg(test)]
    pub(crate) async fn create_in_with_deadline(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        id: Uuid,
        request: &Value,
        authority: &InferenceAuthority,
        prepared: bool,
        deadline_at: Option<DateTime<Utc>>,
    ) -> Result<Uuid, StoreError> {
        validate_authority(authority)?;
        let mut request = request.clone();
        if request.get("run_file").is_some() || request.get("execution").is_some() {
            return Err(StoreError::InvalidRequest("Reserved execution fields"));
        }
        validate_request(&mut request)?;
        let deadline = deadline_seconds(&request)?;
        let authority_json = serde_json::to_value(authority)
            .map_err(|_| StoreError::InvalidRequest("Invalid inference authority"))?;

        let state = if prepared {
            InferenceState::Prepared
        } else {
            InferenceState::Queued
        };
        let added = insert_operation(
            transaction,
            id,
            &request,
            &authority_json,
            authority.requester_user_id,
            deadline,
            deadline_at,
            None,
            state,
        )
        .await?;
        if !added {
            let existing = load_operation(transaction, id).await?;
            if existing.request != request
                || existing.authority != authority_json
                || existing.requester_user_id != authority.requester_user_id
                || deadline_at.is_some_and(|deadline| existing.deadline_at != Some(deadline))
                || existing.replay_of_id.is_some()
            {
                return Err(StoreError::Conflict(
                    "An inference identity cannot be reused for another request",
                ));
            }
        }
        Ok(id)
    }

    pub(crate) async fn can_access(
        &self,
        id: Uuid,
        requester_user_id: Option<i32>,
        agent_ids: Option<&[i32]>,
    ) -> Result<bool, StoreError> {
        let allowed_agents =
            agent_ids.map(|ids| ids.iter().map(i32::to_string).collect::<Vec<_>>());
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM llm_inferences WHERE id=$1
             AND NOT authority ? 'work_gateway'
             AND (request#>>'{execution,origin}') IS DISTINCT FROM 'internal'
             AND (authority->>'source_kind') IS DISTINCT FROM 'memory_summary'
             AND (authority->>'source_kind') IS DISTINCT FROM 'memory_work_capture'
             AND (authority->>'source_kind') IS DISTINCT FROM 'document_analysis'
             AND NOT (coalesce(authority->>'source_kind','')='message' AND authority ? 'origin_claim'
                       AND request->>'purpose' IN ('dream.topic_continuity','dream.topic_reuse'))
             AND (authority->>'source_kind') IS DISTINCT FROM 'conversation_process_inputs'
             AND NOT (authority @> '{\"source_kind\":\"process\"}' AND authority ? 'origin_claim'
                      AND request->>'schema_version'=$5)
             AND (authority->>'source_kind') IS DISTINCT FROM $4 AND
             ($3::text[] IS NULL OR requester_user_id=$2 OR request->>'agent_id'=ANY($3)))",
        )
        .bind(id)
        .bind(requester_user_id)
        .bind(allowed_agents)
        .bind(crate::app::goal::TRACKING_SOURCE_KIND)
        .bind(REQUEST_VERSION)
        .fetch_one(&self.pool)
        .await?)
    }

    pub(crate) async fn claim(&self, id: Uuid) -> Result<Option<Claim>, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let (mut operation, attempt) = lock_control(&mut transaction, id).await?;
        if operation.status != InferenceState::Queued
            || operation.authority.get("parked_tool").is_some()
            || attempt.status != InferenceState::Queued
            || !self.owns(&operation)
        {
            return Ok(None);
        }
        if operation.request.get("run_file").is_some() {
            match hydrate_input(id,operation.request.clone()).await {
                Ok(request) => operation.request=request,
                Err(_) => {
                    execution::fail_storage(&mut transaction,&operation,&attempt).await?;
                    transaction.commit().await?;
                    return Err(StoreError::storage());
                }
            }
        }
        let now = database_now(&mut transaction).await?;
        if operation.deadline_expired(now) {
            let mut result = partial_result(&operation.request, "Inference deadline exceeded");
            result["metadata"]["deadline_exceeded"] = json!(true);
            finish_attempt(
                &mut transaction,
                &operation,
                &attempt,
                result,
                InferenceState::Failed,
            )
            .await?;
            transaction.commit().await?;
            return Ok(None);
        }
        let authority = operation.authority()?;
        let token = Uuid::new_v4();
        sqlx::query("UPDATE llm_inferences SET status='running', revision=revision+1 WHERE id=$1")
            .bind(id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            "UPDATE llm_inference_attempts SET status='running', lease_token=$2, started_at=$3,
             lease_expires_at=$3 + make_interval(secs => $4::integer) WHERE id=$1",
        )
        .bind(attempt.id)
        .bind(token)
        .bind(now)
        .bind(LEASE_SECONDS)
        .execute(&mut *transaction)
        .await?;
        if operation.request.get("run_file").is_some() {
            record_control(&mut transaction,id).await?;
        }
        notify_changed(&mut transaction, id).await?;
        transaction.commit().await?;
        Ok(Some(Claim {
            lease: Lease {
                inference_id: id,
                attempt_id: attempt.id,
                token,
            },
            request: operation.request,
            authority,
            deadline_at: operation.deadline_at,
        }))
    }

    pub(crate) async fn heartbeat(&self, lease: &Lease) -> Result<ExecutionControl, StoreError> {
        // Lock in the same order as commands. Do not fetch prompts, authority
        // or results to check a lease. Leave more than the writer's 25s
        // authority window even when this check can skip the renewal.
        let (state, expired) = sqlx::query_as::<_, (InferenceState, bool)>(
            "WITH owner AS MATERIALIZED (
                SELECT id,generation,status,deadline_at FROM llm_inferences WHERE id=$1 FOR UPDATE
             ), held AS MATERIALIZED (
                SELECT a.id,a.lease_expires_at,i.status,i.deadline_at FROM owner i
                JOIN llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
                WHERE a.id=$2 AND a.lease_token=$3 AND a.status='running' FOR UPDATE OF a
             ), valid AS MATERIALIZED (
                SELECT * FROM held WHERE lease_expires_at>clock_timestamp()
                  AND status IN ('running','pausing','stopping')
             ), renewed AS (
                UPDATE llm_inference_attempts a SET lease_expires_at=clock_timestamp()+make_interval(secs=>$4::integer)
                FROM valid v WHERE a.id=v.id AND v.lease_expires_at<=clock_timestamp()+interval '26 seconds'
                RETURNING a.id
             ), permits AS (
                UPDATE llm_provider_permits p SET expires_at=clock_timestamp()+interval '3 minutes'
                FROM llm_calls c, renewed r WHERE c.id=p.call_id AND c.inference_attempt_id=r.id AND c.status='running'
             )
             SELECT status::text,coalesce(deadline_at<=clock_timestamp(),false) FROM valid"
        ).bind(lease.inference_id).bind(lease.attempt_id).bind(lease.token).bind(LEASE_SECONDS)
            .fetch_optional(&self.pool).await?.ok_or(StoreError::LostLease)?;
        Ok(match state {
            InferenceState::Pausing => ExecutionControl::Pause,
            InferenceState::Stopping => ExecutionControl::Stop,
            InferenceState::Running if expired => ExecutionControl::Expired,
            InferenceState::Running => ExecutionControl::Running,
            _ => return Err(StoreError::LostLease),
        })
    }

    pub(crate) async fn finish(
        &self,
        lease: &Lease,
        result: &AIResult,
        interrupted: bool,
    ) -> Result<InferenceState, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let (operation, attempt) = verify_lease(&mut transaction, lease).await?;
        let status =
            finish_owned_attempt(&mut transaction, &operation, &attempt, result, interrupted)
                .await?;
        transaction.commit().await?;
        Ok(status)
    }

    pub(crate) async fn command(
        &self,
        id: Uuid,
        action: InferenceAction,
        command_id: Uuid,
        expected_revision: Option<i32>,
    ) -> Result<CommandReceipt, StoreError> {
        self.command_owned(id, action, command_id, expected_revision, None).await
    }

    pub(super) async fn command_owned(
        &self,
        id: Uuid,
        action: InferenceAction,
        command_id: Uuid,
        expected_revision: Option<i32>,
        actor: Option<(i32, Option<i32>)>,
    ) -> Result<CommandReceipt, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let receipt = self.command_in(&mut transaction,id,action,command_id,expected_revision,actor).await?;
        transaction.commit().await?;
        if matches!(action, InferenceAction::Stop | InferenceAction::Pause) {
            stream::fence(id, receipt.attempt_id);
            stream::fence(id, Self::responses_stream_id(receipt.attempt_id));
        }
        Ok(receipt)
    }

    pub(crate) async fn command_in(
        &self,
        mut transaction: &mut Transaction<'_, Postgres>,
        id: Uuid,
        action: InferenceAction,
        command_id: Uuid,
        expected_revision: Option<i32>,
        actor: Option<(i32, Option<i32>)>,
    ) -> Result<CommandReceipt, StoreError> {
        let owner = actor.map(|(id, _)| id);
        let (mut operation, attempt) = lock_operation(&mut transaction, id).await?;
        if owner.is_some() && matches!(action, InferenceAction::Start | InferenceAction::Resume | InferenceAction::Replay)
            && owner != operation.requester_user_id
        {
            return Err(StoreError::Conflict("The original requester is required"));
        }
        if let Some(receipt) = sqlx::query_as::<_, CommandReceipt>(RECEIPT)
            .bind(command_id)
            .fetch_optional(&mut **transaction)
            .await?
        {
            if receipt.inference_id != id
                || receipt.action != action
                || receipt.expected_revision != expected_revision
            {
                return Err(StoreError::Conflict(
                    "A command identity cannot be reused for another action",
                ));
            }
            return Ok(receipt);
        }
        if expected_revision.is_some_and(|expected| expected != operation.revision) {
            return Err(StoreError::Conflict("Inference revision changed"));
        }
        let legacy = self.direct_only && owner.is_some() && is_legacy_direct(&operation, false);
        if !legacy && operation.request["schema_version"].as_str() != Some(REQUEST_VERSION) {
            if self.direct_only || owner.is_none() || owner != operation.requester_user_id
                || !is_legacy_direct(&operation, true)
            {
                return Err(StoreError::Conflict(
                    "This inference belongs to the Python runtime",
                ));
            }
            historical::adopt(&mut transaction, &mut operation, &attempt, action, actor.and_then(|(_,role)|role)).await?;
        }
        let authority = operation.authority()?;
        if authority.origin_claim.is_some()
            || operation.request["origin"]["kind"]
                .as_str()
                .is_some_and(|kind| kind != "standalone")
        {
            return Err(StoreError::Conflict(
                "This inference is controlled by its source execution",
            ));
        }
        if action != InferenceAction::Stop
            && (journal::is_external_responses_streaming(&operation.request, &authority)
                || journal::is_external_compaction(&operation.request, &authority))
        {
            return Err(StoreError::Conflict(
                "A public Responses stream or compaction cannot be resumed or replayed",
            ));
        }

        let mut replay_id = None;
        let mut applied = true;
        let now = database_now(&mut transaction).await?;
        match action {
            InferenceAction::Replay => {
                let new_id = Uuid::new_v4();
                let mut request = operation.request.clone();
                let mut deadline = None;
                if !legacy {
                    request["run_id"] = json!(new_id);
                }
                let mut binding = operation.authority.clone();
                if operation.request.get("run_file").is_some() {
                    if request["execution"]["origin"] == "api" && authority.authenticated_direct {
                        // The existing HTTP protocol explicitly permits replay
                        // of a prepared or queued public request.
                    } else {
                        if request["execution"]["level"]!="llm_call" ||
                            !request["execution"]["origin"].is_null() ||
                            !matches!(operation.status,InferenceState::Completed|InferenceState::Failed|InferenceState::Stopped) {
                            return Err(StoreError::Conflict("Only finished standalone calls can replay"));
                        }
                        deadline = direct_deadline(&request["direct_limits"], now).map_err(|error| {
                            StoreError::Admission(super::model_admission::AdmissionError::Inference(error))
                        })?;
                    }
                    files::lock_admission(transaction,new_id).await?;
                    binding = execution::replay_authority(&operation,new_id).await?;
                    request=execution::stage_input(new_id,request).await?;
                }
                insert_operation(
                    &mut transaction,
                    new_id,
                    &request,
                    &binding,
                    operation.requester_user_id,
                    deadline_seconds(&request)?,
                    deadline,
                    Some(id),
                    InferenceState::Queued,
                )
                .await?;
                replay_id = Some(new_id);
            }
            InferenceAction::Start if operation.status == InferenceState::Prepared => {
                set_status(&mut transaction, id, InferenceState::Queued).await?;
                sqlx::query("UPDATE llm_inference_attempts SET status='queued' WHERE id=$1")
                    .bind(attempt.id)
                    .execute(&mut **transaction)
                    .await?;
            }
            InferenceAction::Start => {
                return Err(StoreError::Conflict("Only a prepared inference can start"));
            }
            InferenceAction::Resume
                if matches!(
                    operation.status,
                    InferenceState::Paused | InferenceState::Interrupted
                ) =>
            {
                if operation.deadline_expired(now) {
                    return Err(StoreError::Conflict("The inference deadline expired"));
                }
                queue_successor(transaction, &operation).await?;
            }
            InferenceAction::Resume => {
                return Err(StoreError::Conflict(
                    "Only a paused or interrupted inference can resume",
                ));
            }
            InferenceAction::Pause | InferenceAction::Stop => {
                let stop = action == InferenceAction::Stop;
                if matches!(
                    operation.status,
                    InferenceState::Completed | InferenceState::Failed | InferenceState::Stopped
                ) {
                    return Err(StoreError::Conflict("A completed inference is immutable"));
                }
                if attempt.status == InferenceState::Running {
                    if !stop && operation.status == InferenceState::Stopping {
                        return Err(StoreError::Conflict(
                            "A stop already requested cannot become a pause",
                        ));
                    }
                    applied = false;
                    set_status(
                        &mut transaction,
                        id,
                        if stop {
                            InferenceState::Stopping
                        } else {
                            InferenceState::Pausing
                        },
                    )
                    .await?;
                } else if matches!(
                    attempt.status,
                    InferenceState::Prepared | InferenceState::Queued
                ) {
                    let result = partial_result(&operation.request, "");
                    finish_attempt(
                        &mut transaction,
                        &operation,
                        &attempt,
                        result,
                        if stop {
                            InferenceState::Stopped
                        } else {
                            InferenceState::Paused
                        },
                    )
                    .await?;
                } else if stop {
                    set_status(&mut transaction, id, InferenceState::Stopped).await?;
                }
            }
        }
        if action != InferenceAction::Replay
            && !(operation.request.get("run_file").is_some()
                && matches!(action,InferenceAction::Pause|InferenceAction::Stop)
                && matches!(attempt.status,InferenceState::Queued|InferenceState::Prepared)) {
            sqlx::query("UPDATE llm_inferences SET revision=revision+1 WHERE id=$1")
                .bind(id)
                .execute(&mut **transaction)
                .await?;
        }
        if operation.request.get("run_file").is_some() {
            record_control(transaction,id).await?;
        }
        let receipt = sqlx::query_as::<_, CommandReceipt>(
            "INSERT INTO llm_inference_commands(id, inference_id, attempt_id, action, expected_revision,
             applied_at, replay_id, created_at) VALUES($1,$2,$3,$4,$5,$6,$7,clock_timestamp())
             ON CONFLICT(id) DO NOTHING
             RETURNING id, inference_id, attempt_id, action::text, expected_revision, applied_at, replay_id",
        )
        .bind(command_id).bind(id).bind(attempt.id).bind(action).bind(expected_revision)
        .bind(applied.then_some(now)).bind(replay_id).fetch_optional(&mut **transaction).await?
        .ok_or(StoreError::Conflict("A command identity cannot be reused for another action"))?;
        if legacy {
            crate::core::websocket::notify(&mut transaction, "llm_inference.control", None, json!({"id":id})).await?;
        }
        notify_changed(&mut transaction, id).await?;
        Ok(receipt)
    }

    pub(crate) async fn current_result(
        &self,
        id: Uuid,
    ) -> Result<(InferenceState, Option<Value>), StoreError> {
        let (status,attempt,result):(InferenceState,Uuid,Option<Value>)=sqlx::query_as(
            "SELECT i.status::text,a.id,a.result FROM llm_inferences i
             JOIN llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
             WHERE i.id=$1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound)?;
        Ok((status,match result {
            Some(result)=>Some(hydrate_result(id,attempt,result).await?),
            None=>None,
        }))
    }

    pub(crate) async fn read(&self, id: Uuid) -> Result<InferenceSnapshot, StoreError> {
        let mut session = SnapshotConnection::acquire(&self.pool).await?;
        let mut transaction = session.begin().await?;
        let snapshot = self.read_in(&mut transaction, id).await?;
        transaction.commit().await?;
        Ok(snapshot)
    }

    pub(crate) async fn read_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        id: Uuid,
    ) -> Result<InferenceSnapshot, StoreError> {
        let operation = load_operation(transaction, id).await?;
        let mut attempts = sqlx::query_as::<_, AttemptSnapshot>(
            "SELECT a.id, a.number, a.status::text, a.started_at, a.completed_at, a.result,
                    ARRAY(SELECT c.id FROM llm_calls c WHERE c.inference_attempt_id=a.id ORDER BY c.started_at,c.id) call_ids
             FROM llm_inference_attempts a WHERE a.inference_id=$1 ORDER BY a.number",
        ).bind(id).fetch_all(&mut **transaction).await?;
        for attempt in &mut attempts {
            if let Some(result)=attempt.result.take() {
                attempt.result=Some(hydrate_result(id,attempt.id,result).await?);
            }
        }
        let cost = if operation.manually_driven() {
            attempts
                .iter()
                .filter_map(|attempt| attempt.result.as_ref()?.get("cost")?.as_f64())
                .sum()
        } else {
            sqlx::query_scalar(
                "SELECT COALESCE(SUM(c.cost),0)::double precision FROM llm_calls c
                 JOIN llm_inference_attempts a ON a.id=c.inference_attempt_id WHERE a.inference_id=$1",
            )
            .bind(id)
            .fetch_one(&mut **transaction)
            .await?
        };
        Ok(InferenceSnapshot {
            id,
            replay_of_id: operation.replay_of_id,
            status: operation.status,
            request: operation.request,
            attempts,
            cost,
            revision: operation.revision,
            deadline_at: operation.deadline_at,
        })
    }

    pub(crate) async fn terminal_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        id: Uuid,
    ) -> Result<Option<(Value, InferenceAuthority, InferenceState, AIResult)>, StoreError> {
        self.terminal_at_in(transaction, id, None).await
    }

    /// Read only a result whose recorded completion time is within the source lease.
    pub(crate) async fn terminal_before_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        id: Uuid,
        no_later_than: DateTime<Utc>,
    ) -> Result<Option<(Value, InferenceAuthority, InferenceState, AIResult)>, StoreError> {
        self.terminal_at_in(transaction, id, Some(no_later_than))
            .await
    }

    async fn terminal_at_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        id: Uuid,
        cutoff: Option<DateTime<Utc>>,
    ) -> Result<Option<(Value, InferenceAuthority, InferenceState, AIResult)>, StoreError> {
        let terminal: Option<(Value, Value, Option<i32>, InferenceState, Uuid, Value)> = sqlx::query_as(
            "SELECT i.request,i.authority,i.requester_user_id,i.status::text,a.id,a.result
             FROM llm_inferences i JOIN llm_inference_attempts a ON a.inference_id=i.id
             AND a.number=i.generation WHERE i.id=$1 AND i.request->>'schema_version'=$2
             AND i.status IN ('completed','failed','interrupted','stopped') AND a.result IS NOT NULL
             AND ($3::timestamptz IS NULL OR a.completed_at<=$3)",
        )
        .bind(id)
        .bind(REQUEST_VERSION)
        .bind(cutoff)
        .fetch_optional(&mut **transaction)
        .await?;
        let Some((request,authority,requester,status,attempt,result))=terminal else {return Ok(None)};
        let authority = decode_authority(authority, requester)?;
        let request=hydrate_input(id,request).await?;
        let result=serde_json::from_value(hydrate_result(id,attempt,result).await?)
            .map_err(|_| StoreError::InvalidRequest("Invalid stored inference result"))?;
        Ok(Some((request,authority,status,result)))
    }

    /// The source owner may stop its exact queued manual operation before claim.
    pub(crate) async fn stop_manual_source_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        id: Uuid,
        source_kind: &str,
        source_id: &str,
        origin_claim: &Value,
    ) -> Result<bool, StoreError> {
        self.stop_queued_source_in(transaction, id, source_kind, source_id, origin_claim, None)
            .await
    }

    /// Stop an exact native round before a worker can open its transport.
    pub(crate) async fn stop_queued_round_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        id: Uuid,
        source_id: &str,
        origin_claim: &Value,
        purpose: &str,
    ) -> Result<bool, StoreError> {
        self.stop_queued_source_in(
            transaction,
            id,
            "conversation",
            source_id,
            origin_claim,
            Some(purpose),
        )
        .await
    }

    async fn stop_queued_source_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        id: Uuid,
        source_kind: &str,
        source_id: &str,
        origin_claim: &Value,
        round_purpose: Option<&str>,
    ) -> Result<bool, StoreError> {
        let (operation, attempt) = match lock_operation(transaction, id).await {
            Ok(rows) => rows,
            Err(StoreError::NotFound) => return Ok(false),
            Err(error) => return Err(error),
        };
        if operation.status != InferenceState::Queued
            || attempt.status != InferenceState::Queued
            || operation.request["schema_version"].as_str() != Some(REQUEST_VERSION)
            || operation.manually_driven() != round_purpose.is_none()
        {
            return Ok(false);
        }
        let authority = operation.authority()?;
        if authority.source_kind.as_deref() != Some(source_kind)
            || authority.source_id.as_deref() != Some(source_id)
            || authority.origin_claim.as_ref() != Some(origin_claim)
            || round_purpose.is_some_and(|purpose| {
                !authority.has_conversation_inputs()
                    || operation.request["purpose"].as_str() != Some(purpose)
                    || operation.request["origin"]["kind"].as_str() != Some("conversation")
            })
        {
            return Ok(false);
        }
        let result = partial_result(
            &operation.request,
            "The source stopped the queued inference.",
        );
        finish_attempt(
            transaction,
            &operation,
            &attempt,
            result,
            InferenceState::Stopped,
        )
        .await?;
        Ok(true)
    }

    /// The caller holds the authoritative source lock while checking and creating.
    pub(crate) async fn has_active_manual_source_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        existing_id: Uuid,
        source_kind: &str,
        source_id: &str,
        lease_token: Uuid,
    ) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM llm_inferences
             WHERE id<>$1 AND request->>'schema_version'=$2
               AND authority->'manual_driver'='true'::jsonb
               AND authority->>'source_kind'=$3 AND authority->>'source_id'=$4
               AND (status IN ('running','pausing','stopping') OR
                    (status='queued' AND authority#>>'{origin_claim,lease_token}'=$5)))",
        )
        .bind(existing_id)
        .bind(REQUEST_VERSION)
        .bind(source_kind)
        .bind(source_id)
        .bind(lease_token.to_string())
        .fetch_one(&mut **transaction)
        .await?)
    }

    pub(crate) async fn read_events(
        &self,
        id: Uuid,
        attempt_id: Uuid,
        after: i32,
        limit: i64,
    ) -> Result<EventBatch, StoreError> {
        if after < 0 || limit < 1 {
            return Err(StoreError::InvalidRequest(
                "Invalid inference cursor or page size",
            ));
        }
        let page_size = usize::try_from(limit).unwrap_or(usize::MAX);
        let mut session = SnapshotConnection::acquire(&self.pool).await?;
        let mut transaction = session.begin().await?;
        // Use the same validated origin binding as settlement, including for
        // live pages that precede the result. Never load a legacy input here.
        #[derive(FromRow)]
        struct EventHead {
            state: InferenceState,
            final_sequence: Option<i32>,
            result: Option<Value>,
            #[sqlx(flatten)]
            operation: Operation,
        }
        let EventHead {
            state,
            final_sequence,
            result,
            operation,
        } = sqlx::query_as(
            "SELECT a.status::text AS state,a.final_sequence,a.result,
                    i.id,i.replay_of_id,i.requester_user_id,i.status::text,i.revision,
                    i.generation,i.deadline_at,
                    CASE WHEN i.request ? 'run_file' THEN i.request ELSE '{}'::jsonb END AS request,
                    CASE WHEN i.request ? 'run_file' THEN i.authority ELSE '{}'::jsonb END AS authority
             FROM llm_inference_attempts a JOIN llm_inferences i ON i.id=a.inference_id
             WHERE a.inference_id=$1 AND a.id=$2",
        )
        .bind(id)
        .bind(attempt_id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(StoreError::NotFound)?;
        if operation.request.get("run_file").is_some() {
            transaction.commit().await?;
            drop(session);
            let mut page = execution::read_events(
                &operation, attempt_id, after, page_size, state, final_sequence, result,
            )
            .await?;
            // A stop can commit during the file read, even on another worker.
            // Only a live, non-empty page needs to recheck the committed cut.
            if final_sequence.is_none() && !page.events.is_empty()
                && let Some(end) = execution::held_boundary(
                    &mut *self.pool.acquire().await?, id, attempt_id,
                ).await?
            {
                page.events.retain(|event| i64::from(event.sequence) <= end);
            }
            return Ok(page);
        }
        let rows: Vec<(i32, Uuid, Value, Option<String>)> = sqlx::query_as(
            "SELECT e.inference_sequence,e.call_id,e.payload->'message',
                    e.payload#>>'{producer,parent,call_id}' FROM llm_call_events e
             JOIN llm_calls c ON c.id=e.call_id WHERE c.inference_attempt_id=$1 AND e.inference_id=$2
             AND e.inference_sequence>$3 AND e.payload->>'kind'='message'
             ORDER BY e.inference_sequence LIMIT $4",
        ).bind(attempt_id).bind(id).bind(after).bind(limit).fetch_all(&mut *transaction).await?;
        transaction.commit().await?;
        drop(session);
        let mut events: Vec<_> = rows
            .into_iter()
            .map(|(sequence, call_id, message, parent)| InferenceEvent {
                producer: parent.and_then(|id| id.parse().ok()).map(|call_id| {
                    Producer::AgentCall(AgentAttempt { call_id, attempt_id })
                }),
                inference_id: id,
                attempt_id,
                sequence,
                data: EventData::Message { call_id, message },
            })
            .collect();
        if events.len() < page_size
            && let Some(sequence) = final_sequence.filter(|sequence| *sequence > after)
            && let Some(result) = result
        {
            events.push(InferenceEvent {
                producer: result["metadata"]["producer"]["call_id"]
                    .as_str()
                    .and_then(|id| id.parse().ok())
                    .map(|call_id| Producer::AgentCall(AgentAttempt { call_id, attempt_id })),
                inference_id: id,
                attempt_id,
                sequence,
                data: EventData::Result { result },
            });
        }
        Ok(EventBatch { state, events })
    }

    pub(crate) async fn pending(&self) -> Result<Vec<PendingInference>, StoreError> {
        // Provider arbitration only sees requests after claim. Merge aged
        // background requests into the interactive FIFO before that boundary,
        // keeping their original class for the worker's reserved Chat slot.
        Ok(sqlx::query_as(
            "WITH candidates AS (
                SELECT id, created_at, coalesce(request#>>'{origin,kind}'='conversation', false) AS interactive,
                    coalesce(authority->>'source_kind' IN ('memory_summary','conversation_process_inputs')
                       AND authority ? 'origin_claim',false) AS nested
                FROM llm_inferences WHERE status='queued' AND request->>'schema_version'=$1
                AND (NOT $2 OR (authority->'authenticated_direct'='true'::jsonb AND NOT (authority ? 'work_gateway')))
                AND NOT (authority ? 'parked_tool')
                AND authority->'manual_driver' IS DISTINCT FROM 'true'::jsonb
             ), page AS (
             (SELECT * FROM candidates WHERE nested ORDER BY created_at,id LIMIT 20)
             UNION ALL
             (SELECT * FROM candidates WHERE interactive AND NOT nested
              ORDER BY created_at,id LIMIT 20)
             UNION ALL
             (SELECT * FROM candidates WHERE NOT interactive AND NOT nested
              ORDER BY created_at,id LIMIT 20)
             )
             SELECT * FROM page
             ORDER BY nested DESC,
                      (interactive OR (NOT nested AND created_at <= now() - make_interval(secs => $3))) DESC,
                      created_at, id",
        )
        .bind(REQUEST_VERSION)
        .bind(self.direct_only)
        .bind(f64::from(PRIORITY_AGE_SECONDS))
        .fetch_all(&self.pool)
        .await?)
    }

    #[cfg(test)]
    pub(crate) async fn pending_scheduled(&self, worker: &str) -> Result<Vec<Uuid>, StoreError> {
        Ok(self
            .pending_scheduled_workers(&[worker])
            .await?
            .into_iter()
            .map(|(id, _)| id)
            .collect())
    }

    pub(crate) async fn pending_scheduled_workers(
        &self,
        workers: &[&str],
    ) -> Result<Vec<(Uuid, String)>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT id,authority->>'scheduled_worker' FROM llm_inferences
             WHERE status='queued' AND request->>'schema_version'=$1
             AND authority->'manual_driver'='true'::jsonb AND authority->>'scheduled_worker'=ANY($2)
             AND NOT (request ? 'run_file' AND request->'llm_id'='null'::jsonb)
             ORDER BY created_at,id LIMIT 20",
        )
        .bind(REQUEST_VERSION)
        .bind(workers)
        .fetch_all(&self.pool)
        .await?)
    }

    #[cfg(test)]
    pub(crate) async fn recover_expired(&self) -> Result<usize, StoreError> {
        self.recover_with_deadline().await.map(|(count, _)| count)
    }

    pub(super) async fn interrupted_attempts(&self) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
        sqlx::query_as(
            "SELECT i.id,a.id FROM llm_inferences i JOIN llm_inference_attempts a
             ON a.inference_id=i.id AND a.number=i.generation
             WHERE i.status='running' AND a.status='running' AND i.request->>'schema_version'=$1
               AND (i.authority->'manual_driver' IS DISTINCT FROM 'true'::jsonb
                    OR i.authority->>'source_kind'='work' OR i.authority ? 'scheduled_worker')",
        )
        .bind(REQUEST_VERSION)
        .fetch_all(&self.pool)
        .await
    }

    pub(super) async fn resume_after_update(&self, running: Vec<(Uuid, Uuid)>) {
        for (id, previous) in running {
            if let Err(error) = self.resume_replaced_attempt(id, previous).await {
                tracing::error!(%id, %error, "Could not resume inference after update");
            }
        }
    }

    async fn resume_replaced_attempt(&self, id: Uuid, previous: Uuid) -> Result<(), StoreError> {
        let mut tx = self.pool.begin().await?;
        let (op, attempt) = lock_operation(&mut tx, id).await?;
        if attempt.id != previous || attempt.status != InferenceState::Running
            || op.status != InferenceState::Running || op.deadline_expired(attempt.locked_at)
            || !self.owns(&op) || op.authority.get("parked_tool").is_some()
            || op.authority.get("approval_batch").is_some()
        {
            return Ok(());
        }
        let authority = op.authority()?;
        if authority.work_gateway.is_some()
            || journal::is_external_responses_streaming(&op.request, &authority)
            || journal::is_external_compaction(&op.request, &authority)
        {
            return Ok(());
        }
        // Once a tool turn exists, its source owns checkpoint and receipt recovery.
        // Never restart the prompt over an effect that may already have happened.
        let tool_turn: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM llm_calls WHERE inference_attempt_id=$1
                           AND (finish_reason='tool_calls' OR tool_calls <> '[]'::jsonb))",
        ).bind(previous).fetch_one(&mut *tx).await?;
        if tool_turn {
            return Ok(());
        }
        let result = partial_result(&op.request, "Inference interrupted by an online update.");
        finish_attempt(&mut tx, &op, &attempt, result, InferenceState::Interrupted).await?;
        // Storage failures have their own terminal outcome.
        if self.status_in(&mut tx, id).await? == InferenceState::Interrupted {
            queue_successor(&mut tx, &op).await?;
            sqlx::query("UPDATE llm_inferences SET revision=revision+1 WHERE id=$1")
                .bind(id).execute(&mut *tx).await?;
            record_control(&mut tx, id).await?;
            notify_changed(&mut tx, id).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Discover both inference and standalone provider leases in one snapshot.
    /// The indexed existence checks keep historical recovery off the normal
    /// path. Every candidate still needs a fresh check under its own lock.
    pub(super) async fn recover_with_deadline(
        &self,
    ) -> Result<(usize, Option<DateTime<Utc>>), StoreError> {
        #[derive(sqlx::FromRow)]
        struct Recovery {
            attempts: Vec<Uuid>,
            detached: Vec<Uuid>,
            next: Option<DateTime<Utc>>,
            historical: bool,
            legacy_direct: bool,
        }
        let due: Recovery = sqlx::query_as(
            "WITH running AS MATERIALIZED (
                SELECT i.id,a.id AS attempt,a.lease_expires_at AS expires
                FROM llm_inferences i JOIN llm_inference_attempts a
                  ON a.inference_id=i.id AND a.number=i.generation
                WHERE a.status='running' AND i.request->>'schema_version'=$1
                  AND NOT (i.request ? 'run_file' AND i.request->'llm_id'='null'::jsonb
                           AND i.authority->'manual_driver'='true'::jsonb)
                  AND (NOT $2 OR (i.authority->'authenticated_direct'='true'::jsonb
                                  AND NOT (i.authority ? 'work_gateway')))
             ), detached AS MATERIALIZED (
                SELECT p.call_id AS id,p.expires_at AS expires
                FROM llm_provider_permits p JOIN llm_calls c ON c.id=p.call_id
                JOIN llm_call_events e ON e.call_id=c.id AND e.sequence=1
                WHERE c.inference_attempt_id IS NULL AND c.status='running'
                  AND e.payload->>'runtime'='rust'
                  AND (NOT $2 OR c.purpose IN ('audio.transcription','audio.speech','profile.embedding'))
             )
             SELECT ARRAY(SELECT id FROM running WHERE expires<=clock_timestamp()
                          ORDER BY expires,attempt LIMIT 100) AS attempts,
                    ARRAY(SELECT id FROM detached WHERE expires<=clock_timestamp()
                          ORDER BY expires,id LIMIT 100) AS detached,
                    least((SELECT min(expires) FROM running),
                          (SELECT min(expires) FROM detached)) AS next,
                    NOT $2 AND EXISTS (
                        SELECT FROM llm_inferences WHERE status IN ('running','pausing','stopping')
                          AND request->>'schema_version' IS DISTINCT FROM $1
                    ) AS historical,
                    NOT $2 AND EXISTS (
                        SELECT FROM llm_calls c WHERE c.status='running'
                          AND c.inference_attempt_id IS NULL AND c.agent_run_id IS NULL
                          AND c.requester_user_id IS NOT NULL AND c.deleted_at IS NULL
                          AND EXISTS (SELECT FROM llm_call_events e WHERE e.call_id=c.id AND e.sequence=0)
                    ) AS legacy_direct",
        )
        .bind(REQUEST_VERSION)
        .bind(self.direct_only)
        .fetch_one(&self.pool)
        .await?;
        let mut recovered = 0;
        for id in due.attempts {
            let mut transaction = self.pool.begin().await?;
            let (mut operation, attempt) = lock_control(&mut transaction, id).await?;
            let now = attempt.locked_at;
            if !self.owns(&operation) || attempt.status != InferenceState::Running
                || attempt.lease_expires_at.is_none_or(|expires| expires > now)
            {
                continue;
            }
            if operation.request.get("run_file").is_some() {
                stream::fence(id,attempt.id);
                match hydrate_input(id,operation.request.clone()).await {
                    Ok(request)=>operation.request=request,
                    Err(_)=>{
                        execution::fail_storage(&mut transaction,&operation,&attempt).await?;
                        transaction.commit().await?;
                        recovered+=1;
                        continue;
                    }
                }
                if operation.status==InferenceState::Running && !operation.deadline_expired(now)
                    && approvals::recover_checkpoint(&mut transaction,id,attempt.id).await? {
                    transaction.commit().await?;
                    recovered+=1;
                    continue;
                }
            }
            let status = match operation.status {
                InferenceState::Pausing => InferenceState::Paused,
                InferenceState::Stopping => InferenceState::Stopped,
                _ => InferenceState::Interrupted,
            };
            let result = partial_result(
                &operation.request,
                "The execution lease expired. Explicit resume is required.",
            );
            finish_attempt(&mut transaction, &operation, &attempt, result, status).await?;
            transaction.commit().await?;
            recovered += 1;
        }
        recovered += journal::recover_detached(&self.pool, due.detached).await?;
        if due.historical {
            recovered += historical::recover_expired(&self.pool).await?;
        }
        if due.legacy_direct {
            recovered += journal::recover_legacy_direct(&self.pool).await?;
        }
        Ok((recovered, due.next))
    }
}

fn validate_request(request: &mut Value) -> Result<(), StoreError> {
    validate_request_model(request, None)
}

fn validate_request_model(
    request: &mut Value,
    execution: Option<&InferenceAuthority>,
) -> Result<(), StoreError> {
    let managed = execution.is_some_and(managed::is_managed);
    if managed && (request["execution"]["level"] != "agent_run" || !request["agent_id"].is_i64()) {
        return Err(StoreError::InvalidRequest("Invalid managed agent execution"));
    }
    let object = request.as_object_mut().ok_or(StoreError::InvalidRequest(
        "Expected an inference request object",
    ))?;
    let valid_model = if managed {
        object.get("llm_id") == Some(&Value::Null)
    } else {
        object
            .get("llm_id")
            .and_then(Value::as_i64)
            .is_some_and(|id| (1..=i64::from(i32::MAX)).contains(&id))
    };
    if object.get("prompt").and_then(Value::as_str).is_none()
        || !valid_model
        || object.get("agent_id").is_some_and(|agent| {
            !agent.is_null()
                && agent
                    .as_i64()
                    .is_none_or(|id| id < 1 || id > i64::from(i32::MAX))
        })
    {
        return Err(StoreError::InvalidRequest(
            "Invalid inference prompt, model or agent",
        ));
    }
    // The authority and provider credentials are supplied out of band by the server.
    // Tool schemas and prompt text can legitimately mention words such as "token".
    for field in [
        "authority",
        "origin_claim",
        "requester_user_id",
        "api_key",
        "credential",
        "oauth_credentials",
        "authorization",
        "headers",
        "base_url",
    ] {
        if object.keys().any(|key| key.eq_ignore_ascii_case(field)) {
            return Err(StoreError::InvalidRequest(
                "Inference request contains server-owned fields",
            ));
        }
        if object
            .get("parameters")
            .and_then(Value::as_object)
            .is_some_and(|params| {
                params.keys().any(|key| key.eq_ignore_ascii_case(field))
                    || params
                        .get("additional")
                        .and_then(Value::as_object)
                        .is_some_and(|additional| {
                            additional.keys().any(|key| key.eq_ignore_ascii_case(field))
                        })
            })
        {
            return Err(StoreError::InvalidRequest(
                "Inference parameters contain server-owned fields",
            ));
        }
    }
    object.insert(
        "schema_version".into(),
        Value::String(REQUEST_VERSION.into()),
    );
    Ok(())
}

fn validate_authority(authority: &InferenceAuthority) -> Result<(), StoreError> {
    if authority.work_gateway.as_ref().is_some_and(|gateway|
        !authority.authenticated_direct || authority.requester_user_id!=Some(gateway.requester)
        || authority.profile_fallback.is_some() || authority.api_token_label.is_some())
        || authority.sealed_proxy_image.is_some() && !authority.authenticated_direct
        || authority.requester_user_id.is_some_and(|id| id < 1)
        || (authority.authenticated_direct
            && (authority.requester_user_id.is_none()
                || authority.origin_claim.is_some()
                || authority.source_kind.is_some()
                || authority.source_id.is_some()
                || authority.messenger_origin
                || authority.manual_driver
                || authority.scheduled_worker.is_some()))
        || authority
            .source_kind
            .as_ref()
            .is_some_and(|kind| kind.is_empty() || kind.chars().count() > 120)
        || authority
            .source_id
            .as_ref()
            .is_some_and(|id| id.is_empty() || id.chars().count() > 500)
        || authority
            .api_token_label
            .as_ref()
            .is_some_and(|label| label.chars().count() > 100)
        || authority
            .origin_claim
            .as_ref()
            .is_some_and(|claim| !claim.is_object())
        || (authority.manual_driver && authority.origin_claim.is_none())
        || (authority.connection_fallback_prepared
            && (!authority.authenticated_direct || authority.profile_fallback.is_none()))
        || authority.profile_fallback.as_ref().is_some_and(|fallback| {
            (!authority.authenticated_direct && authority.native_chat_claim().is_none()
                && authority.native_work_claim().is_none() && authority.native_objective_claim().is_none())
                || authority.requester_user_id.is_none()
                || authority.manual_driver
                || fallback.profile_id < 1
                || fallback.llm_id < 1
                || fallback.reasoning_effort.as_deref().is_some_and(|effort| {
                    !matches!(effort, "none" | "low" | "medium" | "high" | "xhigh" | "max")
                })
        })
        || authority.scheduled_worker.as_ref().is_some_and(|worker| {
            !authority.manual_driver || worker.is_empty() || worker.chars().count() > 120
        })
        || authority.conversation_input_id.is_some_and(|id| {
            id.is_nil()
                || authority.source_kind.as_deref() != Some("conversation")
                || authority.origin_claim.is_none()
                || authority.manual_driver
        })
        || authority
            .conversation_image
            .as_ref()
            .is_some_and(|image| !authority.image_source_is_native(image))
        || !authority.conversation_input_ids.is_empty()
            && (authority.conversation_input_id.is_some()
                || authority.conversation_input_ids.len() < 2
                || authority.native_chat_claim().is_none()
                || {
                    let mut inputs = HashSet::new();
                    authority
                        .conversation_input_ids
                        .iter()
                        .any(|id| id.is_nil() || !inputs.insert(id))
                })
    {
        return Err(StoreError::InvalidRequest("Invalid inference authority"));
    }
    Ok(())
}

/// A replay is a fresh admission with its own relative duration, still
/// bounded by the original caller's absolute deadline. Without an absolute
/// bound insert_operation derives the deadline from the database clock.
pub(crate) fn direct_deadline(
    limits: &Value,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, InferenceError> {
    let Some(value) = limits.get("deadline_at") else {
        return Ok(None);
    };
    let invalid = InferenceError::InvalidRequest("Invalid direct inference deadline");
    let absolute: DateTime<Utc> = serde_json::from_value(value.clone()).map_err(|_| invalid)?;
    if absolute <= now {
        return Err(InferenceError::Deadline);
    }
    let Some(duration) = limits.get("duration_ms") else {
        return Ok(Some(absolute));
    };
    let relative = duration
        .as_i64()
        .filter(|ms| *ms > 0)
        .and_then(chrono::Duration::try_milliseconds)
        .and_then(|duration| now.checked_add_signed(duration))
        .ok_or(invalid)?;
    Ok(Some(absolute.min(relative)))
}

fn deadline_seconds(request: &Value) -> Result<Option<f64>, StoreError> {
    let value = &request["deadline_seconds"];
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_f64()
        .filter(|seconds| {
            *seconds > 0.0
                && std::time::Duration::try_from_secs_f64(*seconds)
                    .ok()
                    .and_then(|duration| chrono::Duration::from_std(duration).ok())
                    .and_then(|duration| Utc::now().checked_add_signed(duration))
                    .is_some()
        })
        .map(Some)
        .ok_or(StoreError::InvalidRequest("Invalid inference deadline"))
}

async fn insert_operation(
    connection: &mut PgConnection,
    id: Uuid,
    request: &Value,
    authority: &Value,
    requester: Option<i32>,
    deadline_seconds: Option<f64>,
    deadline_at: Option<DateTime<Utc>>,
    replay_of: Option<Uuid>,
    state: InferenceState,
) -> Result<bool, StoreError> {
    let inserted = sqlx::query(
        "INSERT INTO llm_inferences(id,replay_of_id,request,requester_user_id,authority,status,
          generation,revision,event_sequence,created_at,deadline_at)
         VALUES($1,$2,$3,$4,$5,$6,1,1,0,clock_timestamp(),
                coalesce($8,clock_timestamp()+make_interval(secs => $7)))
         ON CONFLICT(id) DO NOTHING",
    )
    .bind(id)
    .bind(replay_of)
    .bind(request)
    .bind(requester)
    .bind(authority)
    .bind(state)
    .bind(deadline_seconds)
    .bind(deadline_at)
    .execute(&mut *connection)
    .await?
    .rows_affected()
        != 0;
    if inserted {
        insert_attempt(connection, id, 1, state).await?;
        if request.get("run_file").is_some() {
            record_control(connection,id).await?;
        }
        notify_changed(connection, id).await?;
    }
    Ok(inserted)
}

async fn queue_successor(db: &mut PgConnection, operation: &Operation) -> Result<(), StoreError> {
    let generation = operation.generation.checked_add(1)
        .ok_or(StoreError::Conflict("The inference has reached its attempt limit"))?;
    insert_attempt(db, operation.id, generation, InferenceState::Queued).await?;
    sqlx::query("UPDATE llm_inferences SET generation=$2, status='queued' WHERE id=$1")
        .bind(operation.id).bind(generation).execute(db).await?;
    Ok(())
}

async fn insert_attempt(
    connection: &mut PgConnection,
    id: Uuid,
    generation: i32,
    state: InferenceState,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO llm_inference_attempts(id,inference_id,number,status) VALUES($1,$2,$3,$4)",
    )
    .bind(Uuid::new_v4())
    .bind(id)
    .bind(generation)
    .bind(state)
    .execute(connection)
    .await?;
    Ok(())
}

async fn load_operation(connection: &mut PgConnection, id: Uuid) -> Result<Operation, StoreError> {
    let mut op=sqlx::query_as::<_, Operation>(OPERATION)
        .bind(id)
        .fetch_optional(connection)
        .await?
        .ok_or(StoreError::NotFound)?;
    op.request=hydrate_input(id,op.request).await?;
    Ok(op)
}

/// The caller holds the analysis row lock shared with batch admission.
/// A checkpoint cannot redirect cancellation to an unrelated inference.
pub(crate) async fn stop_document_batch(
    db: &mut PgConnection,
    analysis: Uuid,
    owner: i32,
    completed: u32,
    pending: Uuid,
) -> Result<bool, StoreError> {
    let batch = |number| Uuid::new_v5(&analysis, format!("document-batch:{number}").as_bytes());
    if pending != batch(completed) && completed.checked_sub(1).map(batch) != Some(pending) {
        return Err(StoreError::Conflict("Unexpected document batch"));
    }
    let (operation, attempt) = lock_control(db, pending).await?;
    if operation.request["purpose"] != "document.analysis" || operation.request["agent_id"] != owner {
        return Err(StoreError::Conflict("Unrelated inference"));
    }
    use InferenceState::*;
    if matches!(operation.status, Completed | Failed | Interrupted | Stopped | Paused) {
        return Ok(false);
    }
    if pending != batch(completed) {
        return Err(StoreError::Conflict("Unexpected active document batch"));
    }
    stop_owned_operation(db, operation, attempt).await
}

/// The caller holds the ProcessRun lock, ahead of the inference lock just
/// as for physical admission. The attempt identity cannot redirect a stop.
pub(crate) async fn stop_process_decision(
    db:&mut PgConnection, run:Uuid, node:Uuid, attempt:Uuid, pending:Uuid,
)->Result<bool,StoreError>{
    if Uuid::new_v5(&attempt,b"simple-llm")!=pending {
        return Err(StoreError::Conflict("Unexpected Process decision"));
    }
    let (operation,physical)=lock_control(db,pending).await?;
    let authority=operation.authority()?;
    let claim=authority.origin_claim.as_ref().ok_or(StoreError::Conflict("Missing Process owner"))?;
    if super::process::call_owner(&authority)!=Some(run)
        || claim["node"]!=json!(node) || claim["attempt"]!=json!(attempt)
        || operation.request["purpose"]!="process.exec" || operation.request["schema_version"]!=REQUEST_VERSION {
        return Err(StoreError::Conflict("Unrelated Process inference"));
    }
    if operation.status.is_terminal() {
        return Ok(false);
    }
    stop_owned_operation(db,operation,physical).await
}

pub(crate) async fn stop_question(db:&mut PgConnection, work:Uuid, inference:Uuid, question:Uuid) -> Result<(), StoreError> {
    let (op, attempt) = lock_control(db, inference).await?;
    if op.authority["source_id"] != json!(work) || op.authority["parked_tool"] != json!(question) {
        return Err(StoreError::LostLease);
    }
    if op.status == InferenceState::Queued {
        stop_owned_operation(db,op,attempt).await?;
    }
    Ok(())
}

async fn stop_owned_operation(db:&mut PgConnection,mut operation:Operation,attempt:Attempt)->Result<bool,StoreError>{
    use InferenceState::*;
    let pending=operation.id;
    if operation.status == Stopping {
        return Ok(true);
    }
    let legacy = operation.request["schema_version"] == "galaris.protocol-inference-request/v1";
    if !legacy && operation.request["schema_version"] != REQUEST_VERSION {
        return Err(StoreError::Conflict("Unsupported inference version"));
    }
    let running = match (operation.status,attempt.status) {
        (Running | Pausing,Running) => {
            set_status(db, pending, Stopping).await?;
            true
        }
        (Queued,Queued) | (Prepared,Prepared) => {
            operation.request = match hydrate_input(pending, operation.request.clone()).await {
                Ok(input) => input,
                Err(_) => {
                    execution::fail_storage(db, &operation, &attempt).await?;
                    return Ok(false);
                }
            };
            finish_attempt(db,&operation,&attempt,partial_result(&operation.request,""),Stopped).await?;
            false
        }
        _ => return Err(StoreError::Conflict("Inconsistent inference attempt")),
    };
    if running || operation.request.get("run_file").is_none() {
        sqlx::query("UPDATE llm_inferences SET revision=revision+1 WHERE id=$1")
            .bind(pending).execute(&mut *db).await?;
    }
    sqlx::query("INSERT INTO llm_inference_commands (id,inference_id,attempt_id,action,created_at,applied_at)
                 VALUES ($1,$2,$3,'stop',clock_timestamp(),CASE WHEN $4 THEN NULL ELSE clock_timestamp() END)")
        .bind(Uuid::new_v4()).bind(pending).bind(attempt.id).bind(running).execute(&mut *db).await?;
    record_control(db, pending).await?;
    if legacy && running {
        crate::core::websocket::notify(db, "llm_inference.control", None, json!({"id":pending})).await?;
    }
    notify_changed(db,pending).await?;
    Ok(running)
}


async fn lock_operation(
    connection: &mut PgConnection,
    id: Uuid,
) -> Result<(Operation, Attempt), StoreError> {
    let (mut operation,attempt)=lock_control(connection,id).await?;
    operation.request=hydrate_input(id,operation.request).await?;
    Ok((operation,attempt))
}

async fn lock_control(
    connection: &mut PgConnection,
    id: Uuid,
) -> Result<(Operation, Attempt), StoreError> {
    let operation = sqlx::query_as::<_, Operation>(sqlx::AssertSqlSafe(format!("{OPERATION} FOR UPDATE")))
        .bind(id)
        .fetch_optional(&mut *connection)
        .await?
        .ok_or(StoreError::NotFound)?;
    // Evaluate the lease clock *after* waiting for the attempt row lock.
    let attempt = sqlx::query_as::<_, Attempt>(
        "WITH held AS MATERIALIZED (
             SELECT id,status::text,lease_token,lease_expires_at FROM llm_inference_attempts
             WHERE inference_id=$1 AND number=$2 FOR UPDATE
         ) SELECT held.*,clock_timestamp() AS locked_at FROM held",
    )
    .bind(id)
    .bind(operation.generation)
    .fetch_one(connection)
    .await?;
    Ok((operation, attempt))
}

async fn verify_lease(
    connection: &mut PgConnection,
    lease: &Lease,
) -> Result<(Operation, Attempt), StoreError> {
    let (mut operation,attempt)=verify_control_lease(connection,lease).await?;
    operation.request=hydrate_input(operation.id,operation.request).await?;
    Ok((operation,attempt))
}

async fn verify_control_lease(
    connection: &mut PgConnection,
    lease: &Lease,
) -> Result<(Operation, Attempt), StoreError> {
    let (operation, attempt) = lock_control(connection, lease.inference_id).await?;
    if attempt.id != lease.attempt_id
        || attempt.status != InferenceState::Running
        || attempt.lease_token != Some(lease.token)
        || attempt
            .lease_expires_at
            .is_none_or(|expires| expires <= attempt.locked_at)
    {
        return Err(StoreError::LostLease);
    }
    Ok((operation, attempt))
}

async fn set_status(
    connection: &mut PgConnection,
    id: Uuid,
    state: InferenceState,
) -> Result<(), StoreError> {
    sqlx::query("UPDATE llm_inferences SET status=$2 WHERE id=$1")
        .bind(id)
        .bind(state)
        .execute(connection)
        .await?;
    Ok(())
}

async fn database_now(connection: &mut PgConnection) -> Result<DateTime<Utc>, StoreError> {
    Ok(sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(connection)
        .await?)
}

async fn next_event_sequence(connection: &mut PgConnection, id: Uuid) -> Result<i32, StoreError> {
    Ok(sqlx::query_scalar(
        "UPDATE llm_inferences SET event_sequence=event_sequence+1 WHERE id=$1 RETURNING event_sequence",
    ).bind(id).fetch_one(connection).await?)
}

pub(crate) async fn notify_changed(connection: &mut PgConnection, id: Uuid) -> Result<(), StoreError> {
    sqlx::query("SELECT pg_notify($1,$2)")
        .bind(CHANGES_CHANNEL)
        .bind(id.to_string())
        .execute(connection)
        .await?;
    Ok(())
}

async fn finish_attempt(
    connection: &mut PgConnection,
    operation: &Operation,
    attempt: &Attempt,
    mut result: Value,
    status: InferenceState,
) -> Result<(), StoreError> {
    if attempt.status.is_terminal() {
        return Err(StoreError::LostLease);
    }
    let manual_driver = operation.manually_driven();
    if status != InferenceState::Completed {
        result["success"] = json!(false);
        result["structured_output"] = Value::Null;
        result["metadata"]
            .as_object_mut()
            .map(|metadata| metadata.remove("sdk_messages"));
        if !manual_driver && let Err(error) =
            journal::restore_partial(connection, attempt.id, &mut result).await {
            if operation.request.get("run_file").is_some() && !matches!(error,StoreError::Database(_)) {
                return execution::fail_storage(connection,operation,attempt).await;
            }
            return Err(error);
        }
    }
    journal::close_abandoned(connection, operation.id, attempt.id, &result).await?;
    if !manual_driver {
        journal::aggregate_usage(connection, attempt.id, &mut result).await?;
    }
    result["metadata"]["inference_id"] = json!(operation.id);
    result["metadata"]["attempt_id"] = json!(attempt.id);
    result["metadata"]["inference_status"] = json!(status);
    let private=operation.request.get("run_file").is_some();
    let sequence=if private {
        let Ok(boundary) = execution::boundary(connection,operation.id,attempt.id).await else {
            return execution::fail_storage(connection,operation,attempt).await;
        };
        let final_sequence=i32::try_from(boundary+1)
            .map_err(|_|StoreError::storage())?;
        sqlx::query("UPDATE llm_inferences SET event_sequence=GREATEST(event_sequence,$2) WHERE id=$1")
            .bind(operation.id).bind(final_sequence).execute(&mut *connection).await?;
        final_sequence
    }else{
        next_event_sequence(connection, operation.id).await?
    };
    if let Some(parent) = operation.agent_attempt(attempt.id) {
        result["metadata"]["producer"] = json!(Producer::AgentCall(parent));
        if !manual_driver || result["metadata"]["sequence"].is_null() {
            result["metadata"]["sequence"] = json!(sequence);
        }
    }
    let failure = (status == InferenceState::Failed)
        .then(|| result["metadata"].as_object())
        .flatten()
        .filter(|metadata| crate::app::incident::reportable(metadata))
        .map(|metadata| crate::app::incident::failure_code(metadata).to_owned());
    let result=match execution::freeze_result(operation,attempt,result).await{
        Ok(reference)=>reference,
        Err(_) =>return execution::fail_storage(connection,operation,attempt).await,
    };
    let now = database_now(connection).await?;
    if private && attempt.status==InferenceState::Running && status!=InferenceState::Interrupted
        && attempt.lease_expires_at.is_some_and(|until|until<=now)
        && operation.status==InferenceState::Running {
        return Err(StoreError::LostLease);
    }
    sqlx::query(
        "UPDATE llm_inference_attempts SET status=$2,completed_at=$3,lease_expires_at=NULL,
         final_sequence=$4,result=$5 WHERE id=$1",
    )
    .bind(attempt.id)
    .bind(status)
    .bind(now)
    .bind(sequence)
    .bind(result)
    .execute(&mut *connection)
    .await?;
    sqlx::query("UPDATE llm_inferences SET status=$2,revision=revision+1 WHERE id=$1")
        .bind(operation.id)
        .bind(status)
        .execute(&mut *connection)
        .await?;
    sqlx::query("UPDATE llm_inference_commands SET applied_at=$2 WHERE attempt_id=$1 AND applied_at IS NULL")
        .bind(attempt.id).bind(now).execute(&mut *connection).await?;
    if private {
        record_control(connection,operation.id).await?;
    }
    if let Some(code) = failure {
        execution::observe_failure(connection, operation, attempt, &code).await;
    }
    notify_terminal(connection, operation).await
}

// Both a regular result and an unreadable journal release the owning queue.
async fn notify_terminal(db: &mut PgConnection, operation: &Operation) -> Result<(), StoreError> {
    let (notice, payload) = match operation.authority["source_kind"].as_str() {
        Some("process") => {
            // Older runs without a source UUID still need a full queue scan.
            let hint = operation.authority["source_id"]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok())
                .map_or(Value::Null, |id| serde_json::json!({"id": id}));
            ("process.wake", hint)
        }
        Some("goal_tracking") => ("goal.wake", Value::Null),
        Some("document_analysis") => ("analysis.wake", Value::Null),
        Some("conversation") => ("conversation.wake", Value::Null),
        Some("message") => ("topic.wake", Value::Null),
        _ => return notify_changed(db, operation.id).await,
    };
    crate::core::websocket::notify(db, notice, None, payload).await?;
    notify_changed(db, operation.id).await
}

/// A lost private result file does not erase the committed decision's source
/// identity. Require the complete standalone binding, never a legacy inline row.
pub(crate) async fn terminal_decision_authority(
    db: &mut PgConnection,
    id: Uuid,
    purpose: &str,
) -> Result<InferenceAuthority, sqlx::Error> {
    sqlx::query_scalar::<_, sqlx::types::Json<InferenceAuthority>>(
        "SELECT authority FROM public.llm_inferences
         WHERE id=$1 AND status IN ('completed','failed','interrupted','stopped')
           AND request ? 'run_file' AND request->'run_id'=to_jsonb(id)
           AND request->>'purpose'=$2 AND request#>>'{origin,kind}'='standalone'
           AND request#>>'{output,kind}'='decision'
           AND request->'agent_id'=authority#>'{origin_claim,agent}'
           AND request->'llm_id'=authority#>'{origin_claim,model}'
           AND authority->'requester_user_id'=to_jsonb(requester_user_id)",
    )
    .bind(id)
    .bind(purpose)
    .fetch_one(db)
    .await
    .map(|authority| authority.0)
}

/// Billable physical calls for an inference, including all its attempts.
pub(crate) async fn inference_cost(
    db: &mut PgConnection,
    id: Uuid,
) -> Result<(i64, f64), sqlx::Error> {
    sqlx::query_as(
        "SELECT count(*), coalesce(sum(c.cost),0)::double precision
         FROM public.llm_inference_attempts a
         JOIN public.llm_calls c ON c.inference_attempt_id=a.id WHERE a.inference_id=$1",
    )
    .bind(id)
    .fetch_one(db)
    .await
}

fn partial_result(request: &Value, message: &str) -> Value {
    let mut result = json!({
        "prompt": request["prompt"].as_str().unwrap_or(""),
        "system_prompt": request["system_prompt"].as_str().unwrap_or(""),
        "messages": [], "execution_time": 0.0, "result": "", "structured_output": null,
        "cost": 0.0, "usage": {}, "tools_used": [], "metadata": {}, "success": false
    });
    if !message.is_empty() {
        result["metadata"]["error"] = json!(message);
    }
    result
}

fn result_payload(result: &AIResult) -> Result<Value, StoreError> {
    let mut result = serde_json::to_value(result)
        .map_err(|_| StoreError::InvalidRequest("Invalid inference result"))?;
    if !result["metadata"].is_object() {
        result["metadata"] = json!({});
    }
    Ok(result)
}

async fn finish_owned_attempt(
    connection: &mut PgConnection,
    operation: &Operation,
    attempt: &Attempt,
    result: &AIResult,
    interrupted: bool,
) -> Result<InferenceState, StoreError> {
    let expired = operation.deadline_expired(database_now(connection).await?);
    let mut payload = result_payload(result)?;
    let status = match operation.status {
        InferenceState::Pausing => InferenceState::Paused,
        InferenceState::Stopping => InferenceState::Stopped,
        InferenceState::Running if expired => {
            payload["metadata"]["error"] = json!("Inference deadline exceeded");
            payload["metadata"]["deadline_exceeded"] = json!(true);
            payload["metadata"]["error_code"] = json!("deadline");
            InferenceState::Failed
        }
        InferenceState::Running if interrupted => InferenceState::Interrupted,
        InferenceState::Running if result.success => InferenceState::Completed,
        InferenceState::Running => InferenceState::Failed,
        _ => return Err(StoreError::LostLease),
    };
    finish_attempt(connection, operation, attempt, payload, status).await?;
    if operation.request.get("run_file").is_some() {
        return Ok(sqlx::query_scalar("SELECT status::text FROM llm_inference_attempts WHERE id=$1")
            .bind(attempt.id).fetch_one(connection).await?);
    }
    Ok(status)
}
