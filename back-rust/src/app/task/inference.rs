//! Fence model admission against the current Task attempt.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use super::{
    native_plan::{
        MAX_PLAN_LEAVES, PlanningEvidence, RECEIPT_VERSION, Receipt,
        advance::SynthesisStage,
        frozen_plan_limits, plan_schema,
        progress::{matches_current, revision},
        reserve::valid_dispatch_source_in,
    },
    native_text::WORKER as NATIVE_TEXT_WORKER,
};
use crate::app::agent::{
    contracts::{InferenceError, InferenceOrigin, InferenceRequest, Output, PromptRole},
    policy::plan::PlanLimits,
    structured_output::StructuredMode,
};

const DISPATCH_REQUEST_LIMIT: u32 = 3;
pub(super) const PLANNING_REQUEST_LIMIT: u32 = 4;
pub(super) const PLANNING_OUTPUT_RETRIES: u32 = 2;
const SYNTHESIS_REQUEST_LIMIT: u32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TaskStep {
    #[default]
    Execute,
    Dispatch,
    Planning,
    Synthesis,
}

impl TaskStep {
    pub(super) fn is_execute(&self) -> bool {
        *self == Self::Execute
    }

    fn code(self) -> &'static str {
        match self {
            Self::Execute => "execute",
            Self::Dispatch => "dispatch",
            Self::Planning => "planning",
            Self::Synthesis => "synthesis",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TaskDriver {
    Internal,
    ClaudeEmbedded,
}

impl TaskDriver {
    pub(super) fn code(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::ClaudeEmbedded => "claude_embedded",
        }
    }
}

/// Trusted scheduler state or a verified, scoped Claude credential.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TaskClaim {
    pub task_id: Uuid,
    pub attempt_id: Uuid,
    pub run_id: Uuid,
    pub agent_id: i32,
    pub model_id: i32,
    pub model_code: String,
    pub reasoning_effort: Option<String>,
    pub executor_profile_effort: Option<String>,
    pub request_limit: Option<u32>,
    pub driver: TaskDriver,
}

#[derive(Clone, Debug)]
pub(crate) struct TaskAuthority {
    pub requester_user_id: Option<i32>,
    pub lease_token: Uuid,
    pub lease_until: DateTime<Utc>,
    pub request_limit: Option<u32>,
    pub correlation_ref: String,
    pub(super) phase_inference_id: Option<Uuid>,
    pub(super) planning_limits: Option<PlanLimits>,
}

impl TaskClaim {
    pub fn origin(&self) -> InferenceOrigin {
        InferenceOrigin::Task {
            task_id: self.task_id,
            attempt_id: self.attempt_id,
        }
    }

    /// Validate the worker envelope independently of the live database check.
    pub fn permits(&self, request: &InferenceRequest) -> bool {
        self.permits_step(request, TaskStep::Execute)
    }

    pub(crate) fn permits_step(&self, request: &InferenceRequest, step: TaskStep) -> bool {
        request.origin == self.origin()
            && request.run_id == self.run_id
            && request.llm_id == self.model_id
            && request
                .parameters
                .additional
                .get("reasoning_effort")
                .unwrap_or(&Value::Null)
                == &serde_json::json!(self.reasoning_effort)
            && match step {
                TaskStep::Execute => request.purpose == "agent.exec",
                TaskStep::Synthesis => {
                    request.purpose == "agent.synthesis"
                        && self.driver == TaskDriver::Internal
                        && self.request_limit == Some(SYNTHESIS_REQUEST_LIMIT)
                        && request.parameters.temperature == Some(0.2)
                        && request.parameters.max_output_tokens.is_none()
                        && request.history.is_empty()
                        && matches!(request.output, Output::Text)
                }
                TaskStep::Dispatch => {
                    request.purpose == "agent.dispatch"
                        && self.driver == TaskDriver::Internal
                        && self.request_limit == Some(DISPATCH_REQUEST_LIMIT)
                        && request.parameters.temperature == Some(0.0)
                        && request.parameters.max_output_tokens == Some(256)
                        && matches!(&request.output, Output::Registered { spec }
                            if spec.contract == "galaris.dispatcher.active/v5"
                                && spec.mode == StructuredMode::Tool && spec.resolve().is_ok())
                        && !has_output_correction(request)
                }
                TaskStep::Planning => {
                    request.purpose == "agent.planning"
                        && self.driver == TaskDriver::Internal
                        && self.executor_profile_effort.as_deref() == Some("high")
                        && self.request_limit == Some(PLANNING_REQUEST_LIMIT)
                        && request.parameters.temperature == Some(0.0)
                        && matches!(&request.output, Output::ToolJson { name, schema }
                            if name == "final_result" && *schema == plan_schema())
                }
            }
    }
}

pub(super) fn has_output_correction(request: &InferenceRequest) -> bool {
    request.history.iter().any(|message| {
        matches!(
            message.role,
            PromptRole::OutputRetryAssistant | PromptRole::OutputRetryFeedback
        )
    })
}

#[derive(FromRow)]
struct ActiveAttempt {
    lease_token: Uuid,
    lease_until: DateTime<Utc>,
    identity: Value,
    checkpoint: Option<Value>,
    worker_id: String,
    attempt_phase: String,
    attempt_number: i32,
    forced_execution: bool,
    chat_linked: bool,
    synthesis: Option<Value>,
    #[sqlx(flatten)]
    position: PlanPosition,
    #[sqlx(flatten)]
    child: ChildScope,
}

#[derive(FromRow)]
struct ChildScope {
    agent_id: Option<i32>,
    requester_user_id: Option<i32>,
    parent_id: Option<Uuid>,
    lease_owner: Option<String>,
    plan_step: Option<Value>,
    execution_scope: Option<Value>,
    parent_proof: Option<Value>,
}

#[derive(FromRow)]
struct ParentLink {
    parent_id: Uuid,
    agent_id: Option<i32>,
    proof: Option<Value>,
}

#[derive(FromRow)]
struct ParkedPlanParent {
    requester_user_id: i32,
    execution_scope: Value,
    chat_linked: bool,
    #[sqlx(flatten)]
    position: PlanPosition,
    #[sqlx(flatten)]
    archived: ArchivedPlanning,
}

#[derive(FromRow)]
struct PlanPosition {
    plan_cursor: Option<Value>,
    plan_step_count: Option<i32>,
}

impl PlanPosition {
    fn matches(&self, ordinal: usize, total: usize) -> bool {
        self.plan_cursor.as_ref() == Some(&json!(ordinal))
            && self
                .plan_step_count
                .and_then(|count| usize::try_from(count).ok())
                == Some(total)
    }
}

#[derive(FromRow)]
struct ArchivedPlanning {
    archived_lease_token: Uuid,
    archived_identity: Option<Value>,
    archived_publication: Option<Value>,
    archived_progress: Option<Value>,
}

impl ArchivedPlanning {
    fn publication(
        &self,
        evidence: PlanningEvidence,
        execution_scope: &Value,
    ) -> Result<Receipt, InferenceError> {
        let receipt = Receipt::deserialize(
            self.archived_publication
                .as_ref()
                .ok_or(InferenceError::Forbidden)?,
        )
        .map_err(|_| InferenceError::Forbidden)?;
        let identity = self
            .archived_identity
            .as_ref()
            .ok_or(InferenceError::Forbidden)?;
        let limits = frozen_plan_limits(identity).map_err(|_| InferenceError::Forbidden)?;
        let mut children = HashSet::new();
        if self.archived_lease_token != evidence.lease_token
            || receipt.evidence != evidence
            || receipt.schema_version != RECEIPT_VERSION
            || receipt.parent_revision <= 0
            || !(1..=limits.max_leaves).contains(&receipt.children.len())
            || receipt
                .children
                .iter()
                .any(|child| child.is_nil() || !children.insert(*child))
            || identity["schema_version"] != "galaris.agent-run-identity/v1"
            || identity["task_step"] != "planning"
            || identity["driver_code"] != "internal"
            || identity["task_id"] != json!(evidence.task_id)
            || identity["attempt_id"] != json!(evidence.attempt_id)
            || identity["request_run_id"] != json!(evidence.run_id)
            || identity["planning_inference_id"] != json!(evidence.inference_id)
            || identity["execution_scope"] != *execution_scope
        {
            return Err(InferenceError::Forbidden);
        }
        Ok(receipt)
    }

    fn progress_matches(&self, receipt: &Receipt, ordinal: usize) -> bool {
        matches_current(
            self.archived_progress.as_ref().unwrap_or(&Value::Null),
            receipt.evidence,
            &receipt.children,
            ordinal,
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ParentProof {
    evidence: PlanningEvidence,
    revision: i32,
    ordinal: usize,
}

/// Acquire the root before a caller takes a child write lock. A stale parent
/// does not block the caller from closing a revoked child and its receipt.
pub(super) async fn lock_task_parent_in(
    transaction: &mut Transaction<'_, Postgres>,
    task_id: Uuid,
) -> Result<(), InferenceError> {
    lock_linked_parent(transaction, task_id).await.map(|_| ())
}

async fn lock_linked_parent(
    transaction: &mut Transaction<'_, Postgres>,
    task_id: Uuid,
) -> Result<Option<ParentLink>, InferenceError> {
    sqlx::query_as::<_, ParentLink>(
        "SELECT parent.id AS parent_id, child.agent_id,
                (SELECT a.data->'native_plan_parent' FROM public.task_attempts a
                 WHERE a.task_id=child.id AND a.worker_id=$2
                   AND (child.lease_token IS NULL OR a.lease_token=child.lease_token)
                 ORDER BY a.attempt_number DESC LIMIT 1) AS proof
         FROM public.tasks child JOIN public.tasks parent ON parent.id=child.parent_id
         WHERE child.id=$1 AND child.lease_owner=$2 AND child.id<>parent.id
         FOR SHARE OF parent",
    )
    .bind(task_id)
    .bind(NATIVE_TEXT_WORKER)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)
}

async fn authorize_parked_parent(
    transaction: &mut Transaction<'_, Postgres>,
    child_id: Uuid,
    link: &ParentLink,
) -> Result<(ParkedPlanParent, ParentProof), InferenceError> {
    let proof = parse_parent_proof(link)?;
    // The parent row is already locked. Lock the exact publication attempt
    // now, before taking any lock on the executable child.
    let parent = sqlx::query_as::<_, ParkedPlanParent>(
        "SELECT parent.requester_user_id, parent.data->'execution_scope' AS execution_scope,
                COALESCE(attempt.data ?| ARRAY['native_chat_task_link','native_chat_task_role_id']
                    OR parent.messenger_message_id IS NOT NULL OR parent.data->>'origin'='conversation'
                    OR EXISTS (SELECT FROM public.conversation_task_links link WHERE link.task_id=parent.id),false)
                    AS chat_linked,
                parent.plan->'cursor' AS plan_cursor,
                CASE WHEN jsonb_typeof(parent.plan->'steps')='array'
                    THEN jsonb_array_length(parent.plan->'steps') END AS plan_step_count,
                attempt.lease_token AS archived_lease_token, attempt.data->'agent_run' AS archived_identity,
                attempt.data->'native_plan_publication' AS archived_publication,
                attempt.data->'native_plan_progress' AS archived_progress
         FROM public.tasks parent
         JOIN public.task_attempts attempt ON attempt.task_id=parent.id AND attempt.id=$2
         WHERE parent.id=$1 AND parent.revision=$3 AND parent.agent_id=$4
           AND parent.requester_user_id IS NOT NULL AND parent.deleted_at IS NULL
           AND parent.parent_id IS NULL AND parent.source_task_id IS NULL
           AND parent.status='PLAN' AND parent.paused AND NOT parent.cancel_requested
           AND parent.data->'pause_reasons'='[\"native_plan_review\"]'::jsonb
           AND parent.lease_owner=$5 AND parent.lease_token IS NULL AND parent.lease_expires_at IS NULL
           AND parent.next_attempt_at IS NULL AND parent.execution_result IS NULL
           AND jsonb_typeof(parent.plan)='object' AND jsonb_typeof(parent.data->'execution_scope')='object'
           AND attempt.worker_id=$5 AND attempt.phase='PLAN' AND attempt.status='SUCCESS'
           AND attempt.finished_at IS NOT NULL
           AND attempt.attempt_number=parent.attempt_count
           AND NOT EXISTS (SELECT FROM public.task_attempts newer WHERE newer.task_id=parent.id
                           AND newer.attempt_number>attempt.attempt_number)
         FOR SHARE OF attempt",
    )
    .bind(proof.evidence.task_id)
    .bind(proof.evidence.attempt_id)
    .bind(proof.revision)
    .bind(link.agent_id.ok_or(InferenceError::Forbidden)?)
    .bind(NATIVE_TEXT_WORKER)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    if !parent.names_current_leaf(child_id, proof)
        || (parent.chat_linked
            && !valid_chat_task_source_in(
                transaction,
                proof.evidence.task_id,
                proof.evidence.attempt_id,
            )
            .await
            .map_err(|_| InferenceError::Storage)?)
    {
        return Err(InferenceError::Forbidden);
    }
    Ok((parent, proof))
}

impl ParkedPlanParent {
    fn names_current_leaf(&self, child_id: Uuid, proof: ParentProof) -> bool {
        self.archived
            .publication(proof.evidence, &self.execution_scope)
            .is_ok_and(|publication| {
                self.position
                    .matches(proof.ordinal, publication.children.len())
                    && revision(publication.parent_revision, proof.ordinal).ok()
                        == Some(proof.revision)
                    && publication.children.get(proof.ordinal) == Some(&child_id)
                    && self.archived.progress_matches(&publication, proof.ordinal)
            })
    }
}

fn parse_parent_proof(link: &ParentLink) -> Result<ParentProof, InferenceError> {
    let mut proof = link
        .proof
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .ok_or(InferenceError::Forbidden)?;
    let ordinal = proof
        .remove("plan_step")
        .and_then(|value| value.as_u64())
        .and_then(|value| usize::try_from(value).ok())
        .filter(|value| *value < MAX_PLAN_LEAVES)
        .ok_or(InferenceError::Forbidden)?;
    let revision = proof
        .remove("parent_revision")
        .and_then(|value| value.as_i64())
        .and_then(|value| i32::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or(InferenceError::Forbidden)?;
    let evidence = PlanningEvidence::deserialize(Value::Object(proof))
        .map_err(|_| InferenceError::Forbidden)?;
    if evidence.task_id != link.parent_id {
        return Err(InferenceError::Forbidden);
    }
    Ok(ParentProof {
        evidence,
        revision,
        ordinal,
    })
}

/// Verify that a native leaf still belongs to the parked plan, independently
/// of its own lease. The Task worker can close a revoked leaf after this check.
pub(crate) async fn validate_task_parent_in(
    transaction: &mut Transaction<'_, Postgres>,
    child_id: Uuid,
) -> Result<(), InferenceError> {
    let link = lock_linked_parent(transaction, child_id).await?;
    let parent = match &link {
        Some(link) => Some(authorize_parked_parent(transaction, child_id, link).await?),
        None => None,
    };
    let child = sqlx::query_as::<_, ChildScope>(
        "SELECT task.agent_id, task.requester_user_id, task.parent_id, task.lease_owner,
                task.data->'plan_step' AS plan_step, task.data->'execution_scope' AS execution_scope,
                (SELECT a.data->'native_plan_parent' FROM public.task_attempts a
                 WHERE a.task_id=task.id AND a.worker_id=$2
                   AND (task.lease_token IS NULL OR a.lease_token=task.lease_token)
                 ORDER BY a.attempt_number DESC LIMIT 1) AS parent_proof
         FROM public.tasks task WHERE task.id=$1 FOR SHARE",
    )
    .bind(child_id)
    .bind(NATIVE_TEXT_WORKER)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    matches_plan_parent(&child, link.as_ref().zip(parent.as_ref()))
        .then_some(())
        .ok_or(InferenceError::Forbidden)
}

/// Hold the live Task and attempt inside the caller's short journal
/// transaction. The caller commits before starting model I/O.
pub(crate) async fn authorize_task(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &TaskClaim,
) -> Result<TaskAuthority, InferenceError> {
    authorize_task_step(transaction, claim, TaskStep::Execute).await
}

pub(crate) async fn authorize_task_step(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &TaskClaim,
    step: TaskStep,
) -> Result<TaskAuthority, InferenceError> {
    let link = lock_linked_parent(transaction, claim.task_id).await?;
    let parent = match &link {
        Some(link) if step == TaskStep::Execute && claim.driver == TaskDriver::Internal => {
            Some(authorize_parked_parent(transaction, claim.task_id, link).await?)
        }
        Some(_) => return Err(InferenceError::Forbidden),
        None => None,
    };
    let active = sqlx::query_as::<_, ActiveAttempt>(
        r#"SELECT task.agent_id, task.requester_user_id, attempt.lease_token,
                task.lease_expires_at AS lease_until,
                attempt.data->'agent_run' AS identity,
                attempt.data->'agent_checkpoint' AS checkpoint,
                task.parent_id, task.lease_owner, attempt.worker_id, attempt.phase AS attempt_phase,
                attempt.attempt_number, attempt.data->'native_plan_synthesis' AS synthesis,
                COALESCE(attempt.data ? 'native_exec_forced'
                    OR (attempt.data->'agent_run') ? 'native_exec_forced'
                    OR (attempt.worker_id=$5 AND (
                        (attempt.attempt_number=2 AND task.parent_id IS NULL AND task.forced_route='EXEC')
                        OR EXISTS (SELECT FROM public.task_attempts previous WHERE previous.task_id=task.id
                                   AND previous.attempt_number=attempt.attempt_number-1
                                   AND previous.data ? 'native_exec_forced')
                    )),false) AS forced_execution,
                COALESCE(attempt.data ?| ARRAY['native_chat_task_link','native_chat_task_role_id']
                    OR (attempt.worker_id=$5 AND task.parent_id IS NULL AND (
                        task.messenger_message_id IS NOT NULL OR task.data->>'origin'='conversation'
                        OR EXISTS (SELECT FROM public.conversation_task_links l WHERE l.task_id=task.id)
                    )),false) AS chat_linked,
                task.plan->'cursor' AS plan_cursor,
                CASE WHEN jsonb_typeof(task.plan->'steps')='array'
                    THEN jsonb_array_length(task.plan->'steps') END AS plan_step_count,
                task.data->'plan_step' AS plan_step, task.data->'execution_scope' AS execution_scope,
                attempt.data->'native_plan_parent' AS parent_proof
         FROM public.tasks task
         JOIN public.task_attempts attempt ON attempt.task_id = task.id
         JOIN public.agents agent ON agent.id = task.agent_id AND agent.deleted_at IS NULL
         WHERE task.id = $1 AND attempt.id = $2 AND task.agent_id = $3
           AND NOT task.paused AND NOT task.cancel_requested
           AND (($4 = 'execute' AND task.status = 'EXEC')
                OR ($4 = 'dispatch' AND task.status = 'CREATE' AND attempt.phase = 'CREATE'
                    AND task.lease_owner = $5 AND attempt.worker_id = $5)
                OR ($4 = 'planning' AND task.status = 'PLAN' AND attempt.phase = 'PLAN'
                    AND task.lease_owner = $5 AND attempt.worker_id = $5
                    AND task.effort='high' AND NOT task.ai AND NOT task.auto_approve
                    AND task.plan IS NULL AND task.execution_result IS NULL
                    AND task.requester_user_id IS NOT NULL AND task.requester_agent_id IS NULL
                    AND task.parent_id IS NULL AND task.source_task_id IS NULL AND task.goal_id IS NULL
                    AND task.topic_id IS NULL AND task.contact_memory_item_id IS NULL AND task.messages IS NULL
                    AND ((task.messenger_connection_id IS NULL AND task.messenger_message_id IS NULL
                          AND task.message_platform IS NULL AND task.message_group_id IS NULL)
                         OR EXISTS (SELECT FROM public.conversation_task_links link WHERE link.task_id=task.id))
                    AND task.data->'execution_scope'=attempt.data#>'{agent_run,execution_scope}'
                    AND task.data#>'{execution_scope,grants}'='[]'::jsonb
                    AND attempt.attempt_number=task.attempt_count
                    AND NOT EXISTS (SELECT FROM public.task_attempts newer WHERE newer.task_id=task.id
                                    AND newer.attempt_number>attempt.attempt_number))
                OR ($4 = 'synthesis' AND task.status='PLAN' AND attempt.phase='PLAN'
                    AND task.lease_owner=$5 AND attempt.worker_id=$5 AND task.effort='high'
                    AND task.parent_id IS NULL AND task.source_task_id IS NULL
                    AND task.requester_user_id IS NOT NULL AND task.execution_result IS NULL
                    AND task.data->'execution_scope'=attempt.data#>'{agent_run,execution_scope}'
                    AND task.data#>'{execution_scope,grants}'='[]'::jsonb
                    AND attempt.data#>'{native_plan_synthesis,execution_scope}'=task.data->'execution_scope'
                    AND attempt.data#>'{native_plan_synthesis,parent_revision}'=to_jsonb(task.revision-1)
                    AND attempt.data#>'{native_plan_synthesis,attempt_id}'=to_jsonb(attempt.id)
                    AND attempt.data#>'{native_plan_synthesis,lease_token}'=to_jsonb(attempt.lease_token)
                    AND attempt.data#>'{native_plan_synthesis,run_id}'=attempt.data#>'{agent_run,request_run_id}'
                    AND attempt.data#>'{native_plan_synthesis,inference_id}'=attempt.data#>'{agent_run,synthesis_inference_id}'
                    AND attempt.attempt_number=task.attempt_count
                    AND NOT EXISTS (SELECT FROM public.task_attempts newer WHERE newer.task_id=task.id
                                    AND newer.attempt_number>attempt.attempt_number)))
           AND task.deleted_at IS NULL AND task.lease_expires_at IS NOT NULL
           AND task.lease_token = attempt.lease_token
           AND attempt.status = 'CLAIMED' AND attempt.finished_at IS NULL
           AND task.data->'_agent_run_identity' = attempt.data->'agent_run'
         FOR SHARE OF task, attempt, agent"#,
    )
    .bind(claim.task_id)
    .bind(claim.attempt_id)
    .bind(claim.agent_id)
    .bind(step.code())
    .bind(NATIVE_TEXT_WORKER)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;

    let attempt_matches_parent = active.child.parent_id.is_none()
        || match &parent {
            Some(_) => active.worker_id == NATIVE_TEXT_WORKER && active.attempt_phase == "DISPATCH",
            None => active.worker_id != NATIVE_TEXT_WORKER,
        };
    let phase_key = match step {
        TaskStep::Execute if active.forced_execution || active.chat_linked => {
            Some("execution_inference_id")
        }
        TaskStep::Dispatch if active.chat_linked => Some("dispatch_inference_id"),
        TaskStep::Planning => Some("planning_inference_id"),
        TaskStep::Synthesis => Some("synthesis_inference_id"),
        _ => None,
    };
    let phase_inference_id = phase_key
        .map(|key| {
            active.identity[key]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok())
                .filter(|id| !id.is_nil())
                .ok_or(InferenceError::Forbidden)
        })
        .transpose()?;
    if !matches_binding(claim, &active.identity)
        || !step_matches_identity(claim, &active.identity, step)
        || !matches_plan_parent(&active.child, link.as_ref().zip(parent.as_ref()))
        || !attempt_matches_parent
        || checkpoint_blocks(claim, active.checkpoint.as_ref())
    {
        return Err(InferenceError::Forbidden);
    }
    if active.chat_linked
        && (claim.driver != TaskDriver::Internal
            || !valid_chat_task_source_in(transaction, claim.task_id, claim.attempt_id)
                .await
                .map_err(|_| InferenceError::Storage)?
            || (!active.forced_execution
                && step != TaskStep::Synthesis
                && ((step == TaskStep::Execute
                    && !matches_execution_profile(claim, &active.identity))
                    || !valid_chat_dispatch_in(transaction, claim, step)
                        .await
                        .map_err(|_| InferenceError::Storage)?)))
    {
        return Err(InferenceError::Forbidden);
    }
    if active.forced_execution
        && (step != TaskStep::Execute
            || !forced_execution_identity_matches(claim, &active.identity)
            || !valid_forced_dispatch_in(transaction, claim, active.chat_linked)
                .await
                .map_err(|_| InferenceError::Storage)?)
    {
        return Err(InferenceError::Forbidden);
    }
    if step == TaskStep::Synthesis {
        validate_synthesis_publication(transaction, claim.task_id, &active).await?;
    }
    let planning_limits = if step == TaskStep::Planning {
        if !valid_dispatch_source_in(transaction, claim.task_id, claim.attempt_id)
            .await
            .map_err(|_| InferenceError::Storage)?
        {
            return Err(InferenceError::Forbidden);
        }
        Some(frozen_plan_limits(&active.identity).map_err(|_| InferenceError::Forbidden)?)
    } else {
        None
    };
    // Measure against PostgreSQL after the locking read has completed.
    let live = sqlx::query_scalar::<_, bool>("SELECT clock_timestamp() < $1::timestamptz")
        .bind(active.lease_until)
        .fetch_one(&mut **transaction)
        .await
        .map_err(|_| InferenceError::Storage)?;
    if !live {
        return Err(InferenceError::Forbidden);
    }
    Ok(TaskAuthority {
        requester_user_id: active.child.requester_user_id,
        lease_token: active.lease_token,
        lease_until: active.lease_until,
        request_limit: claim.request_limit,
        correlation_ref: format!("task:{}:attempt:{}", claim.task_id, claim.attempt_id),
        phase_inference_id,
        planning_limits,
    })
}

fn forced_execution_identity_matches(claim: &TaskClaim, identity: &Value) -> bool {
    identity["schema_version"] == "galaris.agent-run-identity/v1"
        && identity["native_exec_forced"] == true
        && identity["task_id"] == json!(claim.task_id)
        && identity["attempt_id"] == json!(claim.attempt_id)
        && matches_execution_profile(claim, identity)
}

fn matches_execution_profile(claim: &TaskClaim, identity: &Value) -> bool {
    matches!(
        (
            identity["effort"].as_str(),
            claim.executor_profile_effort.as_deref()
        ),
        (Some("standard" | "high"), Some("standard")) | (Some("high"), Some("high"))
    )
}

/// Bind delegated Task work to the exact durable Chat acceptance. Once Chat
/// admits a Task, its selected role is evidence of that decision. Revoking
/// Chat access may prevent later Messenger delivery without changing the
/// accepted work's Task lease or authority.
pub(in crate::app::task) async fn valid_chat_task_source_in(
    transaction: &mut Transaction<'_, Postgres>,
    task_id: Uuid,
    attempt_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
            SELECT FROM public.tasks t JOIN public.task_attempts a ON a.task_id=t.id
            JOIN public.conversation_task_links l ON l.task_id=t.id
            JOIN public.conversation_rounds r ON r.id=l.round_id
            JOIN public.conversation_round_messages i ON i.round_id=r.id AND i.role='input' AND i.sequence=1
            JOIN public.messenger_messages m ON m.id=i.message_id AND m.id=t.messenger_message_id
            JOIN public.messenger_rooms room ON room.id=r.room_id AND room.id=m.messenger_room_id
            JOIN public.connections c ON c.id=room.connection_id AND c.id=m.connection_id
            JOIN public.services s ON s.id=c.service_id AND s.id=m.service_id AND s.code='chat'
            JOIN public.messenger_users sender ON sender.id=m.sender_messenger_user_id
            JOIN public.conversation_round_attempts prepared
                ON prepared.round_id=r.id AND prepared.attempt_number=r.attempt_count AND prepared.worker_id=$4
            JOIN public.llm_inferences inference ON inference.id=prepared.id
            JOIN public.llm_inference_attempts receipt
                ON receipt.inference_id=inference.id AND receipt.number=inference.generation
            WHERE t.id=$1 AND a.id=$2 AND t.lease_owner=$3 AND a.worker_id=$3
              AND a.data->'native_chat_task_link'=to_jsonb(l.id) AND a.data ? 'native_chat_task_role_id'
              AND l.action_key ~ '^direct-submit:[0-9a-f]{32}$'
              AND t.data->>'conversation_action_key'=l.action_key
              AND t.data->'conversation_round_id'=to_jsonb(r.id) AND t.data->'message_id'=to_jsonb(m.id)
              AND t.data->>'origin'='conversation' AND t.data#>'{execution_scope,grants}'='[]'::jsonb
              AND t.data#>'{execution_scope,source_task_id}'=to_jsonb(t.id)
              AND t.data#>'{execution_scope,delivery_owner_task_id}'=to_jsonb(t.id)
              AND t.parent_id IS NULL AND t.source_task_id IS NULL AND t.requester_agent_id IS NULL
              AND t.goal_id IS NULL AND t.topic_id IS NULL AND t.contact_memory_item_id IS NULL
              AND NOT t.ai AND NOT t.auto_approve AND t.execution_result IS NULL
              AND (t.messages IS NULL OR t.messages='[]'::jsonb)
              AND c.id=t.messenger_connection_id AND c.agent_id=t.agent_id
              AND t.message_platform='internal' AND t.message_group_id=r.room_id::text
              AND room.kind='direct' AND room.conversation_type='text'
              AND r.requester_user_id=t.requester_user_id AND r.topic_id IS NULL AND r.driver_code='internal'
              AND m.requester_user_id=t.requester_user_id AND m.platform='internal' AND m.direction='inbound'
              AND m.status='admitted' AND m.deleted_at IS NULL AND m.reply_to IS NULL AND m.attachments='[]'::jsonb
              AND sender.galaris_user_id=t.requester_user_id AND sender.service_id=c.service_id
              AND sender.id=m.messenger_user_id AND sender.external_id=m.user_id AND NOT sender.is_ai
              AND inference.status='completed' AND receipt.status='completed' AND receipt.completed_at IS NOT NULL
              AND inference.requester_user_id=t.requester_user_id
              AND inference.request->>'purpose'='conversation.task_objective'
              AND inference.request#>'{origin,round_id}'=to_jsonb(r.id)
              AND inference.authority->>'source_kind'='conversation'
              AND inference.authority#>>'{origin_claim,kind}'='task_objective'
              AND inference.authority#>'{origin_claim,input_id}'=to_jsonb(m.id)
              AND inference.authority#>'{origin_claim,role_id}'=a.data->'native_chat_task_role_id'
              AND inference.authority#>'{origin_claim,round,round_id}'=to_jsonb(r.id)
              AND inference.authority#>'{origin_claim,round,attempt_id}'=to_jsonb(prepared.id)
              AND inference.authority#>'{origin_claim,round,lease_token}'=to_jsonb(prepared.lease_token)
              AND ((r.status='RUNNING' AND r.lease_owner=$4 AND NOT r.effect_started
                    AND r.lease_token=prepared.lease_token AND receipt.completed_at<r.lease_expires_at
                    AND r.control_action IS NULL AND prepared.status='CLAIMED' AND i.consumed_at IS NULL)
                   OR (r.status='SUCCEEDED' AND r.delivery_state='DELIVERED' AND r.effect_started
                       AND prepared.status='SUCCESS' AND receipt.completed_at<=prepared.finished_at
                       AND i.consumed_at>=receipt.completed_at
                       AND r.execution_result#>'{metadata,deterministic_control}'='true'::jsonb
                       AND EXISTS (
                           SELECT FROM public.conversation_round_messages output
                           JOIN public.messenger_messages ack ON ack.id=output.message_id AND ack.messenger_room_id=r.room_id
                           WHERE output.round_id=r.id AND output.role='output' AND output.response_sequence=1
                             AND output.sequence=1 AND ack.platform='internal' AND ack.direction='outbound'
                             AND ack.remote_message_id='standalone-round:'||r.id::text
                       )))
        )"#,
    )
    .bind(task_id)
    .bind(attempt_id)
    .bind(NATIVE_TEXT_WORKER)
    .bind(crate::app::conversation::task_command::worker::WORKER)
    .fetch_one(&mut **transaction)
    .await
}

/// A bare Chat Task reserves a real CREATE dispatch. Execution or planning
/// binds to that acknowledged decision under its own attempt and lease.
async fn valid_chat_dispatch_in(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &TaskClaim,
    step: TaskStep,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
            SELECT FROM public.tasks t JOIN public.task_attempts a ON a.task_id=t.id
            WHERE t.id=$1 AND a.id=$2 AND a.worker_id=$3 AND a.attempt_number=t.attempt_count
              AND t.forced_route IS NULL AND t.forced_effort IS NULL
              AND a.data#>>'{agent_run,schema_version}'='galaris.agent-run-identity/v1'
              AND a.data#>'{agent_run,task_id}'=to_jsonb(t.id)
              AND a.data#>'{agent_run,attempt_id}'=to_jsonb(a.id)
              AND NOT EXISTS (SELECT FROM public.task_attempts newer WHERE newer.task_id=t.id
                              AND newer.attempt_number>a.attempt_number)
              AND t.plan IS NULL
              AND (($4='dispatch' AND a.attempt_number=1 AND a.phase='CREATE' AND t.dispatch_result IS NULL
                    AND a.data#>'{native_text,inference_id}'=a.data#>'{agent_run,dispatch_inference_id}')
                   OR (a.attempt_number=2 AND a.data#>'{agent_run,effort}'=to_jsonb(t.effort)
                       AND (($4='execute' AND a.phase='DISPATCH' AND t.effort IN ('standard','high')
                             AND t.dispatch_result#>'{decision,route}'='"EXEC"'::jsonb
                             AND a.data#>'{native_text,inference_id}'=a.data#>'{agent_run,execution_inference_id}')
                            OR ($4='planning' AND a.phase='PLAN' AND t.effort='high'
                                AND a.data->'native_plan_workflow'='true'::jsonb
                                AND t.dispatch_result#>'{decision,route}'='"PLAN"'::jsonb))
                       AND t.dispatch_result @> '{"success":true,"driver_code":"internal",
                           "decision":{"organization":"direct"}}'::jsonb
                       AND t.dispatch_result#>'{decision,effort}'=to_jsonb(t.effort)
                       AND t.dispatch_result#>'{decision,clarification_questions}'='[]'::jsonb
                       AND EXISTS (
                           SELECT FROM public.task_attempts dispatch
                           WHERE dispatch.task_id=t.id AND dispatch.attempt_number=1 AND dispatch.worker_id=$3
                             AND dispatch.phase='CREATE' AND dispatch.status='SUCCESS'
                             AND dispatch.finished_at IS NOT NULL AND NOT dispatch.retryable
                             AND dispatch.data->'native_chat_task_link'=a.data->'native_chat_task_link'
                             AND dispatch.data->'native_chat_task_role_id'=a.data->'native_chat_task_role_id'
                             AND dispatch.data#>>'{agent_run,task_step}'='dispatch'
                             AND t.dispatch_result#>'{decision_inference,inference_id}'=dispatch.data#>'{native_text,inference_id}'
                             AND t.dispatch_result#>'{decision_inference,inference_id}'=dispatch.data#>'{agent_run,dispatch_inference_id}'
                             AND t.dispatch_result#>'{decision_inference,run_id}'=dispatch.data#>'{agent_run,request_run_id}'
                             AND dispatch.data #> ARRAY['agent_inference_receipts',
                                 t.dispatch_result#>>'{decision_inference,inference_id}'] = jsonb_build_object(
                                     'run_id',t.dispatch_result#>'{decision_inference,run_id}','status','completed')
                       )))
        )"#,
    )
    .bind(claim.task_id)
    .bind(claim.attempt_id)
    .bind(NATIVE_TEXT_WORKER)
    .bind(step.code())
    .fetch_one(&mut **transaction)
    .await
}

/// Verify the deterministic decision and the model-free CREATE phase while
/// the caller holds the root and live execution attempt.
async fn valid_forced_dispatch_in(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &TaskClaim,
    chat_linked: bool,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
            SELECT FROM public.tasks t JOIN public.task_attempts a ON a.task_id=t.id
            JOIN public.task_attempts dispatch ON dispatch.task_id=t.id AND dispatch.attempt_number=1
            WHERE t.id=$1 AND a.id=$2 AND t.lease_owner=$3 AND a.worker_id=$3
              AND a.attempt_number=2 AND t.attempt_count=2 AND a.phase='DISPATCH'
              AND NOT EXISTS (SELECT FROM public.task_attempts newer WHERE newer.task_id=t.id
                              AND newer.attempt_number>a.attempt_number)
              AND t.forced_route='EXEC' AND t.forced_effort IN ('standard','high')
              AND t.effort=t.forced_effort AND a.data#>'{agent_run,effort}'=to_jsonb(t.forced_effort)
              AND NOT t.ai AND NOT t.auto_approve AND t.parent_id IS NULL AND t.source_task_id IS NULL
              AND t.goal_id IS NULL AND t.topic_id IS NULL AND t.contact_memory_item_id IS NULL
              AND t.requester_user_id IS NOT NULL AND t.requester_agent_id IS NULL
              AND ($5 OR (t.messenger_connection_id IS NULL AND t.messenger_message_id IS NULL
                    AND t.message_platform IS NULL AND t.message_group_id IS NULL
                    AND NOT (a.data ?| ARRAY['native_chat_task_link','native_chat_task_role_id'])))
              AND (t.messages IS NULL OR t.messages='[]'::jsonb)
              AND t.plan IS NULL AND t.execution_result IS NULL
              AND a.data->'native_exec_forced'='true'::jsonb
              AND t.dispatch_result @> '{"success":true,"cost":0,
                 "decision_inference":null,"decision":{"route":"EXEC","organization":"direct"}}'::jsonb
              AND t.dispatch_result->>'driver_code'=$4
              AND t.dispatch_result#>'{decision,effort}'=to_jsonb(t.forced_effort)
              AND t.dispatch_result#>'{decision,clarification_questions}'='[]'::jsonb
              AND dispatch.worker_id=$3 AND dispatch.phase='CREATE' AND dispatch.status='SUCCESS'
              AND dispatch.finished_at IS NOT NULL AND NOT dispatch.retryable AND dispatch.cost=0
              AND dispatch.data->'native_exec_forced'='true'::jsonb
              AND NOT (dispatch.data ?| ARRAY['agent_run','native_text'])
            FOR SHARE OF dispatch
        )"#,
    )
    .bind(claim.task_id)
    .bind(claim.attempt_id)
    .bind(NATIVE_TEXT_WORKER)
    .bind(claim.driver.code())
    .bind(chat_linked)
    .fetch_one(&mut **transaction)
    .await
}

async fn validate_synthesis_publication(
    transaction: &mut Transaction<'_, Postgres>,
    task_id: Uuid,
    active: &ActiveAttempt,
) -> Result<(), InferenceError> {
    let stage_data = active.synthesis.as_ref().ok_or(InferenceError::Forbidden)?;
    let stage = SynthesisStage::deserialize(stage_data).map_err(|_| InferenceError::Forbidden)?;
    stage
        .validate_shape()
        .map_err(|_| InferenceError::Forbidden)?;
    let scope = active
        .child
        .execution_scope
        .as_ref()
        .ok_or(InferenceError::Forbidden)?;
    let evidence = stage.publication;
    if evidence.task_id != task_id {
        return Err(InferenceError::Forbidden);
    }
    // Both attempts must name the same private synthesis reservation. Hold the
    // archived source row through physical admission as well as the live root.
    let archived = sqlx::query_as::<_, ArchivedPlanning>(
        "SELECT lease_token AS archived_lease_token, data->'agent_run' AS archived_identity,
                data->'native_plan_publication' AS archived_publication,
                data->'native_plan_progress' AS archived_progress
         FROM public.task_attempts
         WHERE task_id=$1 AND id=$2 AND worker_id=$3 AND attempt_number=$4 - 1
           AND phase='PLAN' AND status='SUCCESS' AND finished_at IS NOT NULL
           AND data->'native_plan_synthesis'=$5::jsonb
         FOR SHARE",
    )
    .bind(task_id)
    .bind(evidence.attempt_id)
    .bind(NATIVE_TEXT_WORKER)
    .bind(active.attempt_number)
    .bind(stage_data)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    let publication = archived.publication(evidence, scope)?;
    let count = publication.children.len();
    if (active.chat_linked
        && !valid_chat_task_source_in(transaction, task_id, evidence.attempt_id)
            .await
            .map_err(|_| InferenceError::Storage)?)
        || !active.position.matches(count, count)
        || stage.published_revision != publication.parent_revision
        || stage.child_ids() != publication.children
        || !stage
            .matches_archived_progress(archived.archived_progress.as_ref().unwrap_or(&Value::Null))
        || (count > 1 && !archived.progress_matches(&publication, count))
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

fn matches_plan_parent(
    child: &ChildScope,
    parent: Option<(&ParentLink, &(ParkedPlanParent, ParentProof))>,
) -> bool {
    match parent {
        Some((link, (parent, proof))) => {
            child.parent_id == Some(link.parent_id)
                && child.agent_id == link.agent_id
                && child.lease_owner.as_deref() == Some(NATIVE_TEXT_WORKER)
                && child.parent_proof == link.proof
                && child.plan_step.as_ref() == Some(&json!(proof.ordinal))
                && child.requester_user_id == Some(parent.requester_user_id)
                && child.execution_scope.as_ref() == Some(&parent.execution_scope)
        }
        None => {
            child.parent_proof.is_none()
                && (child.parent_id.is_none()
                    || child.lease_owner.as_deref() != Some(NATIVE_TEXT_WORKER))
        }
    }
}

fn step_matches_identity(claim: &TaskClaim, identity: &Value, step: TaskStep) -> bool {
    match step {
        TaskStep::Execute => identity
            .get("task_step")
            .is_none_or(|value| value.as_str() == Some("execute")),
        TaskStep::Synthesis => {
            claim.driver == TaskDriver::Internal
                && identity["task_step"] == "synthesis"
                && identity["task_id"] == serde_json::json!(claim.task_id)
                && identity["attempt_id"] == serde_json::json!(claim.attempt_id)
                && identity["request_limit"].as_u64() == Some(u64::from(SYNTHESIS_REQUEST_LIMIT))
                && claim.request_limit == Some(SYNTHESIS_REQUEST_LIMIT)
                && claim.executor_profile_effort.as_deref() == Some("high")
        }
        TaskStep::Dispatch => {
            claim.driver == TaskDriver::Internal
                && identity["task_step"].as_str() == Some("dispatch")
                && identity["task_id"] == serde_json::json!(claim.task_id)
                && identity["attempt_id"] == serde_json::json!(claim.attempt_id)
                && identity["request_limit"].as_u64() == Some(u64::from(DISPATCH_REQUEST_LIMIT))
                && claim.request_limit == Some(DISPATCH_REQUEST_LIMIT)
        }
        TaskStep::Planning => {
            claim.driver == TaskDriver::Internal
                && claim.executor_profile_effort.as_deref() == Some("high")
                && identity["effort"] == "high"
                && identity["schema_version"] == "galaris.agent-run-identity/v1"
                && identity["task_step"] == "planning"
                && identity["task_id"] == serde_json::json!(claim.task_id)
                && identity["attempt_id"] == serde_json::json!(claim.attempt_id)
                && identity["request_limit"].as_u64() == Some(u64::from(PLANNING_REQUEST_LIMIT))
                && claim.request_limit == Some(PLANNING_REQUEST_LIMIT)
        }
    }
}

fn matches_binding(claim: &TaskClaim, identity: &Value) -> bool {
    let run_id = claim.run_id.to_string();
    identity["request_run_id"].as_str() == Some(run_id.as_str())
        && identity["driver_code"].as_str() == Some(claim.driver.code())
        && identity["model_id"].as_i64() == Some(i64::from(claim.model_id))
        && identity["model_code"].as_str() == Some(claim.model_code.as_str())
        && identity["reasoning_effort"] == serde_json::json!(claim.reasoning_effort)
        && identity["executor_profile_effort"] == serde_json::json!(claim.executor_profile_effort)
        && claim.request_limit != Some(0)
        && identity.get("request_limit").is_none_or(|limit| {
            limit.as_u64().filter(|value| *value > 0) == claim.request_limit.map(u64::from)
                && claim.request_limit.is_some()
        })
}

fn checkpoint_blocks(claim: &TaskClaim, checkpoint: Option<&Value>) -> bool {
    let run_id = claim.run_id.to_string();
    checkpoint.is_some_and(|checkpoint| {
        checkpoint["request_run_id"].as_str() == Some(run_id.as_str())
            && match checkpoint["status"].as_str() {
                Some("waiting_for_children" | "waiting_for_console_receipt") => true,
                Some("waiting_for_authorization") => claim.driver == TaskDriver::ClaudeEmbedded,
                _ => false,
            }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::agent::{
            contracts::{ModelParameters, PromptMessage},
            structured_output::StructuredOutputSpec,
        },
        core::{database, settings::Settings},
    };
    use serde_json::json;
    use sqlx::Acquire;

    #[tokio::test]
    #[ignore = "requires the synchronized disposable Rust integration database"]
    async fn postgres_task_forced_execution_needs_both_attempts_and_the_exact_driver()
    -> Result<(), Box<dyn std::error::Error>> {
        let settings = Settings::from_env()?;
        assert_eq!(settings.app_env, "test");
        assert_eq!(settings.database.name, "rust_test");
        let pool = database::pool(&settings.database);
        let mut tx = pool.begin().await?;
        let fixture = Uuid::new_v4().simple();
        let user: i32 = sqlx::query_scalar(
            "INSERT INTO public.users (email,hashed_password,is_active)
             VALUES($1,'synthetic',true) RETURNING id",
        )
        .bind(format!("forced-exec-{fixture}@example.invalid"))
        .fetch_one(&mut *tx)
        .await?;
        let title: i32 = sqlx::query_scalar(
            "INSERT INTO public.titles (label,gender) VALUES ('Synthetic','F') RETURNING id",
        )
        .fetch_one(&mut *tx)
        .await?;
        let agent_id: i32 = sqlx::query_scalar(
            "INSERT INTO public.agents (code,user_id,title_id,first_name,last_name,agent_driver)
             VALUES($1,$2,$3,'Synthetic','Agent','claude_embedded') RETURNING id",
        )
        .bind(format!("forced-exec-{fixture}"))
        .bind(user)
        .bind(title)
        .fetch_one(&mut *tx)
        .await?;
        let claim = TaskClaim {
            task_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            agent_id,
            model_id: 7,
            model_code: "synthetic-standard".into(),
            reasoning_effort: None,
            executor_profile_effort: Some("standard".into()),
            request_limit: Some(5),
            driver: TaskDriver::ClaudeEmbedded,
        };
        let inference_id = Uuid::new_v4();
        let lease = Uuid::new_v4();
        let identity = json!({
            "schema_version":"galaris.agent-run-identity/v1",
            "native_exec_forced":true,"effort":"high","execution_inference_id":inference_id,
            "task_id":claim.task_id,"attempt_id":claim.attempt_id,"request_run_id":claim.run_id,
            "driver_code":claim.driver,"model_id":claim.model_id,"model_code":claim.model_code,
            "reasoning_effort":null,"executor_profile_effort":"standard","request_limit":5,
        });
        let decision = json!({
            "success":true,"driver_code":claim.driver,"cost":0,"decision_inference":null,
            "decision":{"route":"EXEC","effort":"high","organization":"direct","clarification_questions":[]},
        });
        sqlx::query(
            "INSERT INTO public.tasks
                (id,label,status,effort,forced_route,forced_effort,ai,cost,agent_id,requester_user_id,
                 attempt_count,lease_owner,lease_token,lease_expires_at,dispatch_result,data)
             VALUES($1,'Synthetic forced execution','EXEC','high','EXEC','high',false,0,$2,$3,2,$4,$5,
                    clock_timestamp()+interval '10 minutes',$6,$7)",
        )
        .bind(claim.task_id)
        .bind(agent_id)
        .bind(user)
        .bind(NATIVE_TEXT_WORKER)
        .bind(lease)
        .bind(&decision)
        .bind(json!({"_agent_run_identity":identity}))
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"INSERT INTO public.task_attempts
                (id,task_id,attempt_number,phase,status,worker_id,lease_token,finished_at,data)
             VALUES($1,$2,1,'CREATE','SUCCESS',$3,$4,clock_timestamp(),'{"native_exec_forced":true}'),
                   ($5,$2,2,'DISPATCH','CLAIMED',$3,$6,NULL,$7)"#,
        )
        .bind(Uuid::new_v4())
        .bind(claim.task_id)
        .bind(NATIVE_TEXT_WORKER)
        .bind(Uuid::new_v4())
        .bind(claim.attempt_id)
        .bind(lease)
        .bind(json!({"native_exec_forced":true,"agent_run":identity}))
        .execute(&mut *tx)
        .await?;
        let active = authorize_task(&mut tx, &claim)
            .await
            .expect("exact forced high with standard fallback");
        assert_eq!(active.phase_inference_id, Some(inference_id));

        for invalid in [
            json!({"driver_code":"internal"}),
            json!({"decision_inference":{}}),
        ] {
            let mut forged = tx.begin().await?;
            sqlx::query("UPDATE public.tasks SET dispatch_result=dispatch_result||$2 WHERE id=$1")
                .bind(claim.task_id)
                .bind(invalid)
                .execute(&mut *forged)
                .await?;
            assert!(matches!(
                authorize_task(&mut forged, &claim).await,
                Err(InferenceError::Forbidden)
            ));
            forged.rollback().await?;
        }
        let mut forged = tx.begin().await?;
        sqlx::query("UPDATE public.task_attempts SET data=data-'native_exec_forced' WHERE id=$1")
            .bind(claim.attempt_id)
            .execute(&mut *forged)
            .await?;
        assert!(matches!(
            authorize_task(&mut forged, &claim).await,
            Err(InferenceError::Forbidden)
        ));
        forged.rollback().await?;
        sqlx::query("UPDATE public.tasks SET forced_effort='standard' WHERE id=$1")
            .bind(claim.task_id)
            .execute(&mut *tx)
            .await?;
        assert!(matches!(
            authorize_task(&mut tx, &claim).await,
            Err(InferenceError::Forbidden)
        ));
        tx.rollback().await?;
        Ok(())
    }

    #[test]
    fn a_native_plan_leaf_requires_the_exact_parent_link_and_scope() {
        let parent_id = Uuid::new_v4();
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let current = Uuid::new_v4();
        let evidence = PlanningEvidence {
            task_id: parent_id,
            attempt_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            lease_token: Uuid::new_v4(),
            inference_id: Uuid::new_v4(),
        };
        let mut proof = json!(evidence);
        proof["plan_step"] = json!(2);
        proof["parent_revision"] = json!(6);
        let mut link = ParentLink {
            parent_id,
            agent_id: Some(23),
            proof: Some(proof.clone()),
        };
        let parsed = parse_parent_proof(&link).unwrap();
        assert_eq!(
            parsed,
            ParentProof {
                evidence,
                revision: 6,
                ordinal: 2,
            }
        );
        link.parent_id = Uuid::new_v4();
        assert_eq!(parse_parent_proof(&link), Err(InferenceError::Forbidden));
        link.parent_id = parent_id;

        let mut later_leaf = proof.clone();
        later_leaf["plan_step"] = json!(MAX_PLAN_LEAVES);
        let wrong_step = ParentLink {
            parent_id,
            agent_id: Some(23),
            proof: Some(later_leaf),
        };
        assert_eq!(
            parse_parent_proof(&wrong_step),
            Err(InferenceError::Forbidden)
        );

        let scope = json!({"version":1,"grants":[]});
        let completed = [first, second].map(|leaf_id| {
            json!({
                "leaf_id":leaf_id,
                "attempt_id":Uuid::new_v4(),
                "run_id":Uuid::new_v4(),
                "inference_id":Uuid::new_v4(),
                "lease_token":Uuid::new_v4(),
            })
        });
        let mut parked = ParkedPlanParent {
            requester_user_id: 17,
            execution_scope: scope.clone(),
            chat_linked: false,
            position: PlanPosition {
                plan_cursor: Some(json!(2)),
                plan_step_count: Some(3),
            },
            archived: ArchivedPlanning {
                archived_lease_token: evidence.lease_token,
                archived_identity: Some(json!({
                    "schema_version":"galaris.agent-run-identity/v1",
                    "task_step":"planning",
                    "driver_code":"internal",
                    "task_id":evidence.task_id,
                    "attempt_id":evidence.attempt_id,
                    "request_run_id":evidence.run_id,
                    "planning_inference_id":evidence.inference_id,
                    "planning_limits":{"max_depth":3,"max_leaves":3},
                    "execution_scope":scope,
                })),
                archived_publication: Some(json!({
                    "schema_version":RECEIPT_VERSION,
                    "evidence":evidence,
                    "children":[first,second,current],
                    "parent_revision":4,
                })),
                archived_progress: Some(json!({
                    "schema_version":"galaris.native-task-plan-progress/v1",
                    "publication":evidence,
                    "completed":completed,
                })),
            },
        };
        assert!(parked.names_current_leaf(current, parsed));
        assert!(!parked.names_current_leaf(first, parsed));
        parked.archived.archived_identity.as_mut().unwrap()["planning_limits"]["max_leaves"] =
            json!(2);
        assert!(!parked.names_current_leaf(current, parsed));
        parked.archived.archived_identity.as_mut().unwrap()["planning_limits"]["max_leaves"] =
            json!(3);
        parked.archived.archived_progress.as_mut().unwrap()["completed"][0]["leaf_id"] =
            json!(current);
        assert!(!parked.names_current_leaf(current, parsed));
        parked.archived.archived_publication.as_mut().unwrap()["children"][0] = json!(current);
        assert!(!parked.names_current_leaf(current, parsed));
        parked.archived.archived_publication.as_mut().unwrap()["children"][0] = json!(first);
        parked.archived.archived_progress = None;
        assert!(!parked.names_current_leaf(current, parsed));
        let original = ParentProof {
            ordinal: 0,
            revision: 4,
            ..parsed
        };
        parked.position.plan_cursor = Some(json!(0));
        assert!(parked.names_current_leaf(first, original));
        assert!(!parked.names_current_leaf(current, parsed));

        let mut child = ChildScope {
            agent_id: Some(23),
            requester_user_id: Some(17),
            parent_id: Some(parent_id),
            lease_owner: Some(NATIVE_TEXT_WORKER.to_owned()),
            plan_step: Some(json!(2)),
            execution_scope: Some(scope),
            parent_proof: Some(proof),
        };
        let parked = (parked, parsed);
        assert!(matches_plan_parent(&child, Some((&link, &parked))));
        child.plan_step = Some(json!(0));
        assert!(!matches_plan_parent(&child, Some((&link, &parked))));
        child.plan_step = Some(json!(2));
        child.execution_scope = Some(json!({"version":2,"grants":[]}));
        assert!(!matches_plan_parent(&child, Some((&link, &parked))));
        child.parent_proof = None;
        assert!(!matches_plan_parent(&child, None));
        child.lease_owner = None;
        assert!(matches_plan_parent(&child, None));
    }

    #[test]
    fn task_binding_uses_the_admitted_run_driver_and_reasoning_effort() {
        let claim = TaskClaim {
            task_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            agent_id: 1,
            model_id: 2,
            model_code: "synthetic-claude".into(),
            reasoning_effort: Some("high".into()),
            executor_profile_effort: Some("standard".into()),
            request_limit: Some(5),
            driver: TaskDriver::ClaudeEmbedded,
        };
        let mut identity = json!({
            "request_run_id": claim.run_id,
            "driver_code": "claude_embedded",
            "model_id": 2,
            "model_code": "synthetic-claude",
            "reasoning_effort": "high",
            "executor_profile_effort": "standard",
            "request_limit": 5,
        });
        assert!(matches_binding(&claim, &identity));
        identity["request_limit"] = json!(6);
        assert!(!matches_binding(&claim, &identity));
        identity.as_object_mut().unwrap().remove("request_limit");
        assert!(matches_binding(&claim, &identity));
        identity["driver_code"] = json!("internal");
        assert!(!matches_binding(&claim, &identity));
        assert!(checkpoint_blocks(
            &claim,
            Some(&json!({
                "request_run_id": claim.run_id,
                "status": "waiting_for_authorization",
            }))
        ));
        assert!(!checkpoint_blocks(
            &claim,
            Some(&json!({
                "request_run_id": Uuid::new_v4(),
                "status": "waiting_for_authorization",
            }))
        ));
    }

    #[test]
    fn task_dispatch_is_bound_to_its_registered_tool_output_and_phase() {
        let claim = TaskClaim {
            task_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            agent_id: 1,
            model_id: 2,
            model_code: "synthetic-dispatcher".into(),
            reasoning_effort: None,
            executor_profile_effort: None,
            request_limit: Some(DISPATCH_REQUEST_LIMIT),
            driver: TaskDriver::Internal,
        };
        let spec = StructuredOutputSpec::specification(
            "galaris.dispatcher.active/v5",
            StructuredMode::Tool,
            Default::default(),
        )
        .unwrap();
        let mut request = InferenceRequest {
            run_id: claim.run_id,
            llm_id: claim.model_id,
            origin: claim.origin(),
            prompt: "Choose the synthetic task route".into(),
            system_prompt: String::new(),
            history: Vec::new(),
            parameters: ModelParameters {
                temperature: Some(0.0),
                max_output_tokens: Some(256),
                ..Default::default()
            },
            output: Output::Registered { spec: spec.clone() },
            purpose: "agent.dispatch".into(),
            deadline_seconds: None,
        };
        assert!(claim.permits_step(&request, TaskStep::Dispatch));
        assert!(!claim.permits(&request));
        let mut forged = spec;
        forged.mode = StructuredMode::Prompted;
        let correct_output =
            std::mem::replace(&mut request.output, Output::Registered { spec: forged });
        assert!(!claim.permits_step(&request, TaskStep::Dispatch));
        request.output = correct_output;
        request.history.push(PromptMessage {
            role: PromptRole::OutputRetryFeedback,
            content: "synthetic retry".into(),
        });
        assert!(!claim.permits_step(&request, TaskStep::Dispatch));

        let mut identity = json!({
            "task_step": "dispatch", "task_id": claim.task_id,
            "attempt_id": claim.attempt_id, "request_limit": DISPATCH_REQUEST_LIMIT,
        });
        assert!(step_matches_identity(&claim, &identity, TaskStep::Dispatch));
        assert!(!step_matches_identity(&claim, &identity, TaskStep::Execute));
        identity["attempt_id"] = json!(Uuid::new_v4());
        assert!(!step_matches_identity(
            &claim,
            &identity,
            TaskStep::Dispatch
        ));
    }
}
