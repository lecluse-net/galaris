//! Fence model admission against the current Work attempt.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

/// Scheduling hints only. UNION stops at a historical cycle, in which
/// case the caller retains ownership at the leaf.
pub(crate) async fn admission_root(pool:&sqlx::PgPool,work:Uuid)->Result<Option<(Uuid,Option<i32>)>,sqlx::Error>{
    sqlx::query_as("WITH RECURSIVE tree(id,parent,requester) AS (
        SELECT id,COALESCE(parent_id,source_work_id),requester_user_id FROM public.work WHERE id=$1
        UNION SELECT w.id,COALESCE(w.parent_id,w.source_work_id),w.requester_user_id
        FROM public.work w JOIN tree t ON t.parent=w.id)
        SELECT id,requester FROM tree WHERE parent IS NULL")
        .bind(work).fetch_optional(pool).await
}

use super::{
    native_plan::{
        MAX_PUBLISHED_LEAVES, PlanningEvidence, RECEIPT_VERSION, Receipt,
        advance::SynthesisStage,
        frozen_plan_limits, known_plan_schema,
        progress::{matches_current, revision},
        reserve::valid_dispatch_source_in,
    },
    native_text::WORKER as NATIVE_TEXT_WORKER,
};
use crate::app::dispatch::plan::PlanLimits;
use crate::app::harness::checkpoint::Checkpoint;
use crate::app::harness::{
    contracts::{InferenceError, InferenceOrigin, InferenceRequest, Output, PromptRole},
    structured_output::StructuredMode,
};

pub(crate) mod tool_effects;
pub(crate) mod process_operation;

#[cfg(test)]
const DISPATCH_REQUEST_LIMIT: u32 = 3;
pub(super) const PLANNING_OUTPUT_RETRIES: u32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkStep {
    #[default]
    Execute,
    Dispatch,
    Planning,
    PlanningRecovery,
    Synthesis,
}

impl WorkStep {
    pub(super) fn is_execute(&self) -> bool {
        *self == Self::Execute
    }

    fn code(self) -> &'static str {
        match self {
            Self::Execute => "execute",
            Self::Dispatch => "dispatch",
            Self::Planning => "planning",
            Self::PlanningRecovery => "planning_recovery",
            Self::Synthesis => "synthesis",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkDriver {
    Internal,
    ClaudeEmbedded,
}

impl WorkDriver {
    pub(super) fn for_execution(agentic: bool) -> Self {
        if agentic { Self::ClaudeEmbedded } else { Self::Internal }
    }

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::ClaudeEmbedded => "claude_embedded",
        }
    }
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

#[derive(Clone, Debug)]
pub(crate) struct WorkAuthority {
    pub requester_user_id: Option<i32>,
    pub(crate) agent_manager: i32,
    pub(crate) messenger_connection_id: Option<i32>,
    has_checkpoint: bool,
    pub(super) recovery_requested: bool,
    pub lease_token: Uuid,
    pub lease_until: DateTime<Utc>,
    pub request_limit: Option<u32>,
    pub correlation_ref: String,
    pub(super) phase_inference_id: Option<Uuid>,
    pub(super) planning_limits: Option<PlanLimits>,
    pub(super) text_only: bool,
    pub(crate) leaf: Option<LeafTools>,
    pub(crate) process_activity:bool,
    pub(crate) goal_review:bool,
}

impl WorkAuthority {
    /// Valid in the transaction that pinned the Work, agent and requester.
    pub(crate) fn owner(&self) -> Result<i32, InferenceError> {
        self.requester_user_id
            .filter(|id| *id == self.agent_manager)
            .ok_or(InferenceError::Forbidden)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct LeafTools {
    pub(crate) tracked: bool,
    pub(crate) tools: std::collections::BTreeMap<String, Value>,
}

impl WorkClaim {
    pub fn origin(&self) -> InferenceOrigin {
        InferenceOrigin::Work {
            work_id: self.work_id,
            attempt_id: self.attempt_id,
        }
    }

    /// Validate the worker envelope independently of the live database check.
    pub fn permits(&self, request: &InferenceRequest) -> bool {
        self.permits_step(request, WorkStep::Execute)
    }

    pub(crate) fn permits_step(&self, request: &InferenceRequest, step: WorkStep) -> bool {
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
                WorkStep::Execute => request.purpose == "agent.exec",
                WorkStep::Synthesis => {
                    request.purpose == "agent.synthesis"
                        && self.driver == WorkDriver::Internal
                        && self.request_limit.is_some_and(|n| n > 0)
                        && request.parameters.temperature == Some(0.2)
                        && request.parameters.max_output_tokens.is_none()
                        && request.history.is_empty()
                        && matches!(request.output, Output::Text)
                }
                WorkStep::Dispatch => {
                    request.purpose == "agent.dispatch"
                        && self.driver == WorkDriver::Internal
                        && self.request_limit.is_some_and(|n| n > 0)
                        && request.parameters.temperature == Some(0.0)
                        && matches!(request.parameters.max_output_tokens, None | Some(256))
                        && (matches!(&request.output, Output::Registered { spec }
                            if spec.contract == "galaris.dispatcher.active/v5"
                                && spec.mode == StructuredMode::Tool && spec.resolve().is_ok())
                            || matches!(&request.output, Output::Decision { questions }
                                if super::native_text::context::valid(questions)
                                    && crate::app::harness::decision::validate_questions(questions).is_ok()))
                        && !has_output_correction(request)
                }
                WorkStep::PlanningRecovery => {
                    request.purpose == "agent.planning_recovery"
                        && self.driver == WorkDriver::Internal
                        && self.executor_profile_effort.as_deref() == Some("high")
                        && self.request_limit.is_some_and(|n| n > 0)
                        && request.parameters.temperature == Some(0.0)
                        && matches!(&request.output,Output::ToolJson{name,schema} if name=="final_result"
                            && schema == super::native_plan::workflow::recovery::schema())
                }
                WorkStep::Planning => {
                    request.purpose == "agent.planning"
                        && self.driver == WorkDriver::Internal
                        && self.executor_profile_effort.as_deref() == Some("high")
                        && self.request_limit.is_some_and(|n| n > 0)
                        && request.parameters.temperature == Some(0.0)
                        && matches!(&request.output, Output::ToolJson { name, schema }
                            if name == "final_result" && known_plan_schema(schema))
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
    chat_retry: bool,
    agent_manager: i32,
    messenger_connection_id: Option<i32>,
    has_checkpoint: bool,
    recovery_requested: bool,
    synthesis_children:Option<Value>,
    lease_token: Uuid,
    lease_until: DateTime<Utc>,
    identity: Value,
    checkpoint: Option<Value>,
    live_checkpoint: Option<Value>,
    worker_id: String,
    attempt_phase: String,
    attempt_number: i32,
    forced_execution: bool,
    api_source: bool,
    process_activity:bool,
    goal_review:bool,
    referrer_reply:bool,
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
    delegation: Option<Value>,
    parent_id: Uuid,
    agent_id: Option<i32>,
    proof: Option<Value>,
}

#[derive(FromRow)]
struct ParkedPlanParent {
    tracked_leaf: bool,
    catalogue: Option<Value>,
    selected_tools: Value,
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
            || !receipt.bounded(limits)
            || receipt
                .children
                .iter()
                .any(|child| child.is_nil() || !children.insert(*child))
            || identity["schema_version"] != "galaris.agent-run-identity/v1"
            || identity["work_step"] != "planning"
            || identity["driver_code"] != "internal"
            || identity["work_id"] != json!(evidence.work_id)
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
pub(super) async fn lock_work_parent_in(
    transaction: &mut Transaction<'_, Postgres>,
    work_id: Uuid,
) -> Result<(), InferenceError> {
    lock_linked_parent(transaction, work_id).await.map(|_| ())
}

async fn lock_linked_parent(
    transaction: &mut Transaction<'_, Postgres>,
    work_id: Uuid,
) -> Result<Option<ParentLink>, InferenceError> {
    sqlx::query_as::<_, ParentLink>(
        "SELECT parent.id AS parent_id, child.agent_id,child.data->'delegation' AS delegation,
                (SELECT a.data->'native_plan_parent' FROM public.work_attempts a
                 WHERE a.work_id=child.id AND a.worker_id=$2
                   AND (child.lease_token IS NULL OR a.lease_token=child.lease_token)
                 ORDER BY a.attempt_number DESC LIMIT 1) AS proof
         FROM public.work child JOIN public.work parent ON parent.id=child.parent_id
         WHERE child.id=$1 AND child.lease_owner=$2 AND child.id<>parent.id
         FOR SHARE OF parent",
    )
    .bind(work_id)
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
                COALESCE(parent.plan#>>ARRAY['steps',parent.plan->>'cursor','organization']='tracked',false) AS tracked_leaf,
                attempt.data->'native_plan_catalogue' AS catalogue,
                COALESCE(parent.plan#>ARRAY['steps',parent.plan->>'cursor','tools'],'[]'::jsonb) AS selected_tools,
                COALESCE(attempt.data ?| ARRAY['native_chat_work_link','native_chat_work_role_id']
                    OR parent.messenger_message_id IS NOT NULL OR parent.data->>'origin'='conversation'
                    OR EXISTS (SELECT FROM public.conversation_work_links link WHERE link.work_id=parent.id),false)
                    AS chat_linked,
                parent.plan->'cursor' AS plan_cursor,
                CASE WHEN jsonb_typeof(parent.plan->'steps')='array'
                    THEN jsonb_array_length(parent.plan->'steps') END AS plan_step_count,
                attempt.lease_token AS archived_lease_token, attempt.data->'agent_run' AS archived_identity,
                attempt.data->'native_plan_publication' AS archived_publication,
                attempt.data->'native_plan_progress' AS archived_progress
         FROM public.work parent
         JOIN public.work_attempts attempt ON attempt.work_id=parent.id AND attempt.id=$2
         WHERE parent.id=$1 AND parent.revision=$3 AND parent.agent_id=$4
           AND parent.requester_user_id IS NOT NULL AND parent.deleted_at IS NULL
           AND parent.parent_id IS NULL AND (parent.source_work_id IS NULL OR
             (attempt.data ? 'native_chat_work_link' AND parent.data->'_replacement'->>'state'='confirmed'))
           AND parent.status='PLAN' AND parent.paused AND NOT parent.cancel_requested
           AND parent.data->'pause_reasons'='[\"native_plan_review\"]'::jsonb
           AND parent.lease_owner=$5 AND parent.lease_token IS NULL AND parent.lease_expires_at IS NULL
           AND parent.next_attempt_at IS NULL AND parent.execution_result IS NULL
           AND jsonb_typeof(parent.plan)='object' AND jsonb_typeof(parent.data->'execution_scope')='object'
           AND attempt.worker_id=$5 AND attempt.phase='PLAN' AND attempt.status='SUCCESS'
           AND attempt.finished_at IS NOT NULL
           AND attempt.attempt_number+CASE WHEN attempt.data->'native_plan_recovery'=parent.data->'blocked_recovery'
               AND parent.data#>>'{blocked_recovery,status}' IN ('replan','fail','failed')
               AND EXISTS (SELECT FROM public.work_attempts decision
                 WHERE decision.work_id=parent.id AND decision.worker_id=$5 AND decision.phase='PLAN'
                   AND decision.attempt_number=parent.attempt_count AND decision.finished_at IS NOT NULL
                   AND decision.status IN ('SUCCESS','ERROR')
                   AND to_jsonb(decision.id)=parent.data#>'{blocked_recovery,attempt_id}'
                   AND decision.data#>'{native_plan_recovery,inference_id}'=parent.data#>'{blocked_recovery,inference_id}')
               THEN 1 ELSE 0 END=parent.attempt_count
           AND NOT EXISTS (SELECT FROM public.work_attempts newer WHERE newer.work_id=parent.id
                           AND newer.attempt_number>parent.attempt_count)
         FOR SHARE OF attempt",
    )
    .bind(proof.evidence.work_id)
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
            && !valid_chat_work_source_in(
                transaction,
                proof.evidence.work_id,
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
        .filter(|value| *value < MAX_PUBLISHED_LEAVES)
        .ok_or(InferenceError::Forbidden)?;
    let revision = proof
        .remove("parent_revision")
        .and_then(|value| value.as_i64())
        .and_then(|value| i32::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or(InferenceError::Forbidden)?;
    let evidence = PlanningEvidence::deserialize(Value::Object(proof))
        .map_err(|_| InferenceError::Forbidden)?;
    if evidence.work_id != link.parent_id {
        return Err(InferenceError::Forbidden);
    }
    Ok(ParentProof {
        evidence,
        revision,
        ordinal,
    })
}

/// Verify that a native leaf still belongs to the parked plan, independently
/// of its own lease. The Work worker can close a revoked leaf after this check.
pub(crate) async fn validate_work_parent_in(
    transaction: &mut Transaction<'_, Postgres>,
    child_id: Uuid,
) -> Result<(), InferenceError> {
    let link = lock_linked_parent(transaction, child_id).await?;
    if let Some(link) = &link
        && let Some(proof) = &link.delegation
    {
        return super::native_text::delegation::validate(
            transaction,
            child_id,
            link.parent_id,
            proof,
        )
        .await;
    }
    let parent = match &link {
        Some(link) => Some(authorize_parked_parent(transaction, child_id, link).await?),
        None => None,
    };
    let child = sqlx::query_as::<_, ChildScope>(
        "SELECT work.agent_id, work.requester_user_id, work.parent_id, work.lease_owner,
                work.data->'plan_step' AS plan_step, work.data->'execution_scope' AS execution_scope,
                (SELECT a.data->'native_plan_parent' FROM public.work_attempts a
                 WHERE a.work_id=work.id AND a.worker_id=$2
                   AND (work.lease_token IS NULL OR a.lease_token=work.lease_token)
                 ORDER BY a.attempt_number DESC LIMIT 1) AS parent_proof
         FROM public.work work WHERE work.id=$1 FOR SHARE",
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

/// Hold the live Work and attempt inside the caller's short journal
/// transaction. The caller commits before starting model I/O.
pub(crate) async fn authorize_work(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
) -> Result<WorkAuthority, InferenceError> {
    authorize_work_access(transaction, claim, true).await
}

pub(crate) async fn authorize_work_access(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
    tools: bool,
) -> Result<WorkAuthority, InferenceError> {
    let active = authorize_work_step(transaction, claim, WorkStep::Execute).await?;
    // Text-only turns may authenticate their own model requests, never tools.
    if tools && active.text_only {
        return Err(InferenceError::Forbidden);
    }
    // A gateway credential can outlive the SDK startup check. The Work and
    // attempt locks above fence a concurrent checkpoint writer until commit.
    if claim.driver == WorkDriver::ClaudeEmbedded && active.has_checkpoint {
        return Err(InferenceError::Forbidden);
    }
    Ok(active)
}

/// A fresh Claude turn cannot restore a previous SDK session or its effects.
/// Check both copies under the caller's Work and attempt locks. Reading a
/// settled outcome does not start a turn and must remain possible.
pub(super) async fn has_checkpoint(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
) -> Result<bool, InferenceError> {
    sqlx::query_scalar(
        "SELECT NULLIF(w.data->'_agent_run_checkpoint','null'::jsonb) IS NOT NULL
             OR NULLIF(a.data->'agent_checkpoint','null'::jsonb) IS NOT NULL
         FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id
         WHERE w.id=$1 AND a.id=$2",
    )
    .bind(claim.work_id)
    .bind(claim.attempt_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)
}

pub(crate) async fn authorize_work_step(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
    step: WorkStep,
) -> Result<WorkAuthority, InferenceError> {
    authorize_step_in(transaction, claim, step, None).await
}

/// Measure against PostgreSQL after the locking reads have completed.
/// The caller still holds the Work, attempt and agent in this transaction.
pub(crate) async fn check_lease(
    transaction: &mut Transaction<'_, Postgres>,
    lease_until: DateTime<Utc>,
) -> Result<(), InferenceError> {
    let live = sqlx::query_scalar::<_, bool>("SELECT clock_timestamp() < $1::timestamptz")
        .bind(lease_until)
        .fetch_one(&mut **transaction)
        .await
        .map_err(|_| InferenceError::Storage)?;
    live.then_some(()).ok_or(InferenceError::Forbidden)
}

/// Check both the current Work and attempt snapshots under the same locks
/// used to reserve an inference or admit a provider call. Reading an already
/// settled outcome does not start a new model call.
pub(super) async fn authorize_step_in(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
    step: WorkStep,
    new_call: Option<&InferenceRequest>,
) -> Result<WorkAuthority, InferenceError> {
    let link = lock_linked_parent(transaction, claim.work_id).await?;
    let delegated = link.as_ref().is_some_and(|l| l.delegation.is_some());
    let parent = match &link {
        Some(link) if step == WorkStep::Execute => {
            if let Some(proof) = &link.delegation {
                super::native_text::delegation::validate(
                    transaction,
                    claim.work_id,
                    link.parent_id,
                    proof,
                )
                .await?;
                None
            } else {
                Some(authorize_parked_parent(transaction, claim.work_id, link).await?)
            }
        }
        Some(_) => return Err(InferenceError::Forbidden),
        None => None,
    };
    let mut active = sqlx::query_as::<_, ActiveAttempt>(
        r#"SELECT work.agent_id, work.requester_user_id, attempt.lease_token,
                (attempt.data ?& ARRAY['native_chat_work_link','native_retry_of']
                 AND NOT attempt.data ?| ARRAY['native_exec_forced','native_synthesis_children']) IS TRUE AS chat_retry,
                agent.user_id AS agent_manager, work.messenger_connection_id,
                (COALESCE(work.message_platform='openai' OR work.data ? 'native_openai',false)
                  OR (work.parent_id IS NOT NULL AND EXISTS (SELECT FROM public.work root
                        WHERE root.id=work.parent_id AND (root.message_platform='openai' OR root.data ? 'native_openai')))) AS api_source,
                coalesce(work.data->'native_process_activity'='true'::jsonb,false) AS process_activity,
                EXISTS(SELECT FROM public.goals review WHERE review.id=work.goal_id AND review.is_weekly_retrospective) AS goal_review,
                coalesce(work.goal_id IS NOT NULL AND work.data#>'{input_request,consumed}'='true'::jsonb,false) AS referrer_reply,
                work.lease_expires_at AS lease_until,
                attempt.data->'agent_run' AS identity,
                (NULLIF(work.data->'_agent_run_checkpoint','null'::jsonb) IS NOT NULL
                 OR NULLIF(attempt.data->'agent_checkpoint','null'::jsonb) IS NOT NULL) AS has_checkpoint,
                coalesce(attempt.data#>>'{call_recovery,state}'='requested',false) AS recovery_requested,
                CASE WHEN $6 THEN attempt.data->'agent_checkpoint'
                     WHEN attempt.data ? 'agent_checkpoint' THEN jsonb_build_object(
                       'request_run_id',attempt.data#>'{agent_checkpoint,request_run_id}',
                       'status',attempt.data#>'{agent_checkpoint,status}') END AS checkpoint,
                attempt.data->'native_synthesis_children' AS synthesis_children,
                CASE WHEN $6 THEN work.data->'_agent_run_checkpoint' END AS live_checkpoint,
                work.parent_id, work.lease_owner, attempt.worker_id, attempt.phase AS attempt_phase,
                attempt.attempt_number, attempt.data->'native_plan_synthesis' AS synthesis,
                COALESCE(attempt.data ? 'native_exec_forced'
                    OR (attempt.data->'agent_run') ? 'native_exec_forced'
                    OR (attempt.worker_id=$5 AND
                       to_jsonb(attempt.attempt_number) IS DISTINCT FROM work.data->'native_dispatch_number' AND (
                        (attempt.attempt_number=2 AND work.parent_id IS NULL AND (
                            (work.forced_route='EXEC' AND work.forced_effort IS NOT NULL)
                            OR (work.forced_route IS NULL AND work.forced_effort='standard')))
                        OR EXISTS (SELECT FROM public.work_attempts previous WHERE previous.work_id=work.id
                                   AND previous.attempt_number=attempt.attempt_number-1
                                   AND previous.data ? 'native_exec_forced')
                    )),false) AS forced_execution,
                COALESCE(attempt.data ?| ARRAY['native_chat_work_link','native_chat_work_role_id']
                    OR (attempt.worker_id=$5 AND work.parent_id IS NULL AND (
                        work.messenger_message_id IS NOT NULL OR work.data->>'origin'='conversation'
                        OR EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=work.id)
                    )),false) AS chat_linked,
                work.plan->'cursor' AS plan_cursor,
                CASE WHEN jsonb_typeof(work.plan->'steps')='array'
                    THEN jsonb_array_length(work.plan->'steps') END AS plan_step_count,
                work.data->'plan_step' AS plan_step, work.data->'execution_scope' AS execution_scope,
                attempt.data->'native_plan_parent' AS parent_proof
         FROM public.work work
         JOIN public.work_attempts attempt ON attempt.work_id = work.id
         JOIN public.agents agent ON agent.id = work.agent_id AND agent.deleted_at IS NULL
         WHERE work.id = $1 AND attempt.id = $2 AND work.agent_id = $3
           AND NOT work.paused AND NOT work.cancel_requested
           AND (NOT (attempt.data ? 'native_retry_of') OR attempt.data ? 'native_exec_forced'
             OR ($4='execute' AND attempt.phase='DISPATCH' AND work.lease_owner=$5 AND attempt.worker_id=$5
               AND work.ai AND work.agent_id=agent.id AND work.goal_id IS NOT NULL AND work.requester_user_id IS NOT NULL
               AND work.attempt_count=3 AND attempt.attempt_number=3 AND work.parent_id IS NULL AND work.source_work_id IS NULL
               AND work.data#>'{input_request,consumed}'='true' AND work.data#>>'{input_request,status}'='delivered'
               AND attempt.data#>'{agent_run,native_text_only}'='true' AND attempt.data->'native_text_only'='true'
               AND attempt.data#>'{agent_run,retry_dispatch}'=work.dispatch_result#>'{decision_inference,inference_id}'
               AND EXISTS(SELECT FROM public.work_attempts earlier
                 JOIN public.goal_cycles cycle ON cycle.work_id=earlier.work_id AND cycle.goal_id=work.goal_id
                 JOIN public.goals g ON g.id=cycle.goal_id AND g.agent_id=work.agent_id
                 JOIN public.messenger_interactions i ON to_jsonb(i.id)=earlier.data->'native_input'
                 JOIN public.work c ON i.metadata->'await_work_id'=to_jsonb(c.id)
                 WHERE earlier.work_id=work.id AND earlier.attempt_number=2 AND earlier.status='SUCCESS'
                  AND earlier.phase='DISPATCH' AND earlier.worker_id=$5 AND earlier.finished_at IS NOT NULL
                  AND earlier.data#>>'{native_tools,effects,-1,tool_name}'='goal_ask_referrer'
                  AND to_jsonb(earlier.id)=attempt.data->'native_retry_of'
                  AND earlier.data#>'{agent_run,request_run_id}'=attempt.data#>'{agent_run,request_run_id}'
                  AND i.status='RESOLVED' AND i.kind='goal_referrer_question'
                  AND g.requester_user_id=work.requester_user_id AND (
                    (g.referrer_platform='internal' AND i.user_id='user:'||work.requester_user_id::text)
                    OR (g.referrer_platform IN ('matrix','telegram','whatsapp','nextcloud_talk','one_bot') AND i.metadata ? (g.referrer_platform||'_source')
                        AND i.metadata->(g.referrer_platform||'_answer')=i.resolution->'message_id'))
                  AND i.agent_id=work.agent_id AND i.connection_id=g.referrer_connection_id AND i.user_id=g.referrer_user_id
                  AND i.metadata->'work_id'=to_jsonb(work.id) AND i.metadata->'goal_id'=to_jsonb(g.id)
                  AND work.data#>'{input_request,key}'=to_jsonb(i.id) AND c.parent_id=work.id AND c.source_work_id=work.id
                  AND c.status='SUCCESS' AND c.deleted_at IS NULL AND c.feedback=i.resolution->>'text'
                  AND g.status='ACTIVE' AND g.deleted_at IS NULL AND NOT g.is_weekly_retrospective
                  AND cycle.status='RUNNING' AND cycle.verdict IS NULL AND to_jsonb(cycle.id)=work.data->'goal_cycle_id'))
             OR ($4='execute' AND attempt.phase='DISPATCH' AND attempt.attempt_number=3
                 AND attempt.data ?& ARRAY['native_synthesis_children','native_chat_work_link'])
             OR (
               $4='execute' AND attempt.phase='DISPATCH' AND work.lease_owner=$5 AND attempt.worker_id=$5
               AND work.parent_id IS NULL AND work.source_work_id IS NULL AND work.goal_id IS NULL
               AND work.plan IS NULL AND NOT work.auto_approve AND work.execution_result IS NULL
               AND work.requester_user_id IS NOT NULL AND work.requester_agent_id IS NULL
               AND (work.message_platform IS NULL OR attempt.data ? 'native_chat_work_link')
               AND jsonb_typeof(work.data#>'{execution_scope,grants}')='array'
               AND attempt.attempt_number=work.attempt_count AND work.data->>'organization' IN ('direct','tracked')
               AND work.dispatch_result @> '{"success":true,"driver_code":"internal","decision":{"route":"EXEC"}}'::jsonb
               AND work.dispatch_result#>'{decision,organization}'=work.data->'organization'
               AND work.dispatch_result#>'{decision,effort}'=to_jsonb(work.effort)
               AND attempt.data#>'{agent_run,effort}'=to_jsonb(work.effort)
               AND attempt.data#>'{agent_run,retry_dispatch}'=work.dispatch_result#>'{decision_inference,inference_id}'
               AND EXISTS (SELECT FROM public.work_attempts earlier JOIN public.work_attempts decision
                  ON decision.work_id=earlier.work_id AND decision.worker_id=$5 AND decision.phase='CREATE'
                  AND to_jsonb(decision.attempt_number)=COALESCE(work.data->'native_dispatch_number','1'::jsonb) AND decision.status='SUCCESS' AND decision.finished_at IS NOT NULL
                  AND decision.data#>'{native_text,inference_id}'=attempt.data#>'{agent_run,retry_dispatch}'
                  WHERE earlier.work_id=work.id AND earlier.attempt_number=attempt.attempt_number-1
                  AND earlier.worker_id=$5 AND earlier.phase='DISPATCH' AND earlier.finished_at IS NOT NULL
                  AND to_jsonb(earlier.id)=attempt.data->'native_retry_of'
                  AND NOT (earlier.data ?| ARRAY['native_wait','native_exec_forced'])
                  AND (((earlier.status='ERROR' OR (earlier.status='CANCELLED' AND earlier.data ? 'native_pause_by'))
                         AND NOT earlier.data ? 'agent_checkpoint'
                         AND (NOT (earlier.data ?| ARRAY['native_tools','native_mutations'])
                          OR (NOT earlier.data ? 'native_children'
                         AND work.requester_user_id=agent.user_id AND work.project_task_id IS NULL
                         AND (work.contact_memory_item_id IS NULL OR attempt.data ? 'native_chat_work_link')
                         AND attempt.data->'native_restore_from'=to_jsonb(earlier.id)
                         AND attempt.data#>'{native_text,claim,run_id}'=earlier.data#>'{native_text,claim,run_id}'
                         AND ((attempt.data#>'{native_tools,effects}'=earlier.data#>'{native_tools,effects}'
                               AND jsonb_typeof(attempt.data#>'{native_tools,recovery}')='string')
                           OR (earlier.status='CANCELLED' AND earlier.data ? 'native_pause_by'
                               AND earlier.data#>>'{native_text,claim,driver}'='claude_embedded'
                               AND (earlier.data#>'{native_text,claim}')-'attempt_id'=(attempt.data#>'{native_text,claim}')-'attempt_id'
                               AND attempt.data#>'{native_tools,effects}' @> (earlier.data#>'{native_tools,effects}'))))))
                    OR (earlier.status='WAITING_CHILDREN' AND earlier.attempt_number=2
                         AND NOT earlier.data ? 'native_mutations'
                         AND earlier.data ? 'native_tools' AND work.requester_user_id=agent.user_id
                         AND work.project_task_id IS NULL AND ((work.contact_memory_item_id IS NULL) OR attempt.data ? 'native_chat_work_link')
                         AND earlier.data->'native_children'=attempt.data->'native_synthesis_children')))))
           AND (($4 = 'execute' AND work.status = 'EXEC')
                OR ($4 = 'dispatch' AND work.status = 'CREATE' AND attempt.phase = 'CREATE'
                    AND work.lease_owner = $5 AND attempt.worker_id = $5)
                OR ($4 = 'planning' AND work.status = 'PLAN' AND attempt.phase = 'PLAN'
                    AND work.lease_owner = $5 AND attempt.worker_id = $5
                    AND work.effort='high' AND NOT work.auto_approve
                    AND work.plan IS NULL AND work.execution_result IS NULL
                    AND work.requester_user_id IS NOT NULL AND work.requester_agent_id IS NULL
                    AND work.parent_id IS NULL AND (work.source_work_id IS NULL OR
                         (attempt.data ? 'native_chat_work_link' AND work.data->'_replacement'->>'state'='confirmed')) AND work.goal_id IS NULL
                    AND ((work.contact_memory_item_id IS NULL) OR attempt.data ? 'native_chat_work_link')
                    AND ((work.ai AND work.message_platform='openai' AND work.data ? 'native_openai')
                         OR (work.messages IS NULL AND
                         ((work.messenger_connection_id IS NULL AND work.messenger_message_id IS NULL
                          AND work.message_platform IS NULL AND work.message_group_id IS NULL)
                         OR EXISTS (SELECT FROM public.conversation_work_links link WHERE link.work_id=work.id))))
                    AND work.data->'execution_scope'=attempt.data#>'{agent_run,execution_scope}'
                    AND jsonb_typeof(work.data#>'{execution_scope,grants}')='array'
                    AND attempt.attempt_number=work.attempt_count
                    AND NOT EXISTS (SELECT FROM public.work_attempts newer WHERE newer.work_id=work.id
                                    AND newer.attempt_number>attempt.attempt_number))
                OR ($4='planning_recovery' AND work.status='PLAN' AND attempt.phase='PLAN'
                    AND work.lease_owner=$5 AND attempt.worker_id=$5 AND work.effort='high'
                    AND work.parent_id IS NULL AND (work.source_work_id IS NULL OR
                         (attempt.data ? 'native_chat_work_link' AND work.data->'_replacement'->>'state'='confirmed'))
                    AND work.requester_user_id IS NOT NULL AND work.execution_result IS NULL
                    AND work.data->'execution_scope'=attempt.data#>'{agent_run,execution_scope}'
                    AND jsonb_typeof(work.data#>'{execution_scope,grants}')='array'
                    AND work.data->'blocked_recovery'=attempt.data->'native_plan_recovery'
                    AND work.plan->'cursor'=attempt.data#>'{native_plan_recovery,cursor}'
                    AND attempt.data#>'{native_plan_recovery,inference_id}'=attempt.data#>'{agent_run,recovery_inference_id}'
                    AND attempt.data#>'{native_plan_recovery,attempt_id}'=to_jsonb(attempt.id)
                    AND attempt.attempt_number=work.attempt_count
                    AND EXISTS (SELECT FROM public.work b JOIN public.work_attempts p ON p.work_id=b.parent_id
                        WHERE b.parent_id=work.id AND b.status='SUCCESS' AND b.deleted_at IS NULL
                          AND b.data->'plan_step'=work.plan->'cursor' AND b.data->>'objective_blocker' IS NULL
                          AND to_jsonb(b.id)=attempt.data#>'{native_plan_recovery,blocked_work_id}'
                          AND p.worker_id=$5 AND p.attempt_number=attempt.attempt_number-1 AND p.status='SUCCESS'
                          AND to_jsonb(p.id)=attempt.data#>'{native_plan_recovery,publication}'
                          AND p.data#>ARRAY['native_plan_publication','children',work.plan->>'cursor']=to_jsonb(b.id)))
                OR ($4 = 'synthesis' AND work.status='PLAN' AND attempt.phase='PLAN'
                    AND work.lease_owner=$5 AND attempt.worker_id=$5 AND work.effort='high'
                    AND work.parent_id IS NULL AND (work.source_work_id IS NULL OR
                         (attempt.data ? 'native_chat_work_link' AND work.data->'_replacement'->>'state'='confirmed'))
                    AND work.requester_user_id IS NOT NULL AND work.execution_result IS NULL
                    AND work.data->'execution_scope'=attempt.data#>'{agent_run,execution_scope}'
                    AND jsonb_typeof(work.data#>'{execution_scope,grants}')='array'
                    AND attempt.data#>'{native_plan_synthesis,execution_scope}'=work.data->'execution_scope'
                    AND attempt.data#>'{native_plan_synthesis,parent_revision}'=to_jsonb(work.revision-1)
                    AND attempt.data#>'{native_plan_synthesis,attempt_id}'=to_jsonb(attempt.id)
                    AND attempt.data#>'{native_plan_synthesis,lease_token}'=to_jsonb(attempt.lease_token)
                    AND attempt.data#>'{native_plan_synthesis,run_id}'=attempt.data#>'{agent_run,request_run_id}'
                    AND attempt.data#>'{native_plan_synthesis,inference_id}'=attempt.data#>'{agent_run,synthesis_inference_id}'
                    AND attempt.attempt_number=work.attempt_count
                    AND NOT EXISTS (SELECT FROM public.work_attempts newer WHERE newer.work_id=work.id
                                    AND newer.attempt_number>attempt.attempt_number)))
           AND work.deleted_at IS NULL AND work.lease_expires_at IS NOT NULL
           AND work.lease_token = attempt.lease_token
           AND attempt.status = 'CLAIMED' AND attempt.finished_at IS NULL
           AND work.data->'_agent_run_identity' = attempt.data->'agent_run'
         FOR SHARE OF work, attempt, agent"#,
    )
    .bind(claim.work_id)
    .bind(claim.attempt_id)
    .bind(claim.agent_id)
    .bind(step.code())
    .bind(NATIVE_TEXT_WORKER)
    .bind(new_call.is_some() && step == WorkStep::Execute && claim.driver == WorkDriver::Internal)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;

    if active.referrer_reply {
        if active.identity["native_text_only"]!=true||active.identity.get("retry_dispatch").is_none(){return Err(InferenceError::Forbidden)}
        Box::pin(crate::app::goal::mcp::question::Question::verify_resume(transaction,claim.work_id,claim.agent_id)).await?;
    }
    if active.process_activity{
        if !active.forced_execution || active.chat_linked { return Err(InferenceError::Forbidden); }
        let owner=crate::app::process::mcp::activity::owner(transaction,claim.agent_id).await?;
        if active.child.requester_user_id!=Some(owner){return Err(InferenceError::Forbidden)}
        Box::pin(crate::app::process::mcp::activity::Activity::admit(transaction,claim.work_id,claim.agent_id)).await?;
    }
    if active.api_source
        && !super::native_text::openai::valid_source(
            transaction,
            active.child.parent_id.unwrap_or(claim.work_id),
            claim.agent_id,
        )
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    let attempt_matches_parent = active.child.parent_id.is_none()
        || match &parent {
            Some(_) => active.worker_id == NATIVE_TEXT_WORKER && active.attempt_phase == "DISPATCH",
            None if delegated => {
                active.worker_id == NATIVE_TEXT_WORKER
                    && active.attempt_phase == "DISPATCH"
                    && active.identity["native_text_only"] == true
            }
            None => active.worker_id != NATIVE_TEXT_WORKER,
        };
    let phase_key = match step {
        WorkStep::Execute
            if active.forced_execution
                || active.chat_linked
                || active.identity.get("retry_dispatch").is_some() =>
        {
            Some("execution_inference_id")
        }
        WorkStep::Dispatch if active.chat_linked => Some("dispatch_inference_id"),
        WorkStep::Planning => Some("planning_inference_id"),
        WorkStep::PlanningRecovery => Some("recovery_inference_id"),
        WorkStep::Synthesis => Some("synthesis_inference_id"),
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
        || (!delegated && !matches_plan_parent(&active.child, link.as_ref().zip(parent.as_ref())))
        || !attempt_matches_parent
        || checkpoint_blocks(claim, active.checkpoint.as_ref())
    {
        return Err(InferenceError::Forbidden);
    }
    if let Some(request) = new_call
        && step == WorkStep::Execute
        && claim.driver == WorkDriver::Internal
    {
        let run = claim.run_id.to_string();
        for saved in [active.checkpoint.take(), active.live_checkpoint.take()]
            .into_iter()
            .flatten()
            .filter(|value| !value.is_null())
        {
            if saved
                .get("request_run_id")
                .is_some_and(|id| id != run.as_str())
            {
                return Err(InferenceError::Forbidden);
            }
            let checkpoint = Checkpoint::read(saved, claim.driver.code(), &run)
                .map_err(|_| InferenceError::Forbidden)?;
            // Text restart cannot consume an effect or replace a retained
            // transcript with an unrelated prompt. Python tool histories
            // require their original recovery path.
            if !checkpoint.matches_text_restart(
                &request.history,
                &request.system_prompt,
                &request.prompt,
            )
            {
                return Err(InferenceError::Forbidden);
            }
        }
    }
    if active.chat_retry && !valid_chat_retry_in(transaction, claim.work_id, claim.attempt_id)
        .await.map_err(|_| InferenceError::Storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    if active.chat_linked
        && (!valid_chat_work_source_in(transaction, claim.work_id, claim.attempt_id)
                .await
                .map_err(|_| InferenceError::Storage)?
            || (!active.forced_execution
                && !matches!(step, WorkStep::Synthesis | WorkStep::PlanningRecovery)
                && ((step == WorkStep::Execute
                    && !matches_execution_profile(claim, &active.identity))
                    || !valid_chat_dispatch_in(transaction, claim, step)
                        .await
                        .map_err(|_| InferenceError::Storage)?)))
    {
        return Err(InferenceError::Forbidden);
    }
    if active.forced_execution
        && (step != WorkStep::Execute
            || !forced_execution_identity_matches(claim, &active.identity)
            || !valid_forced_dispatch_in(transaction, claim, active.chat_linked)
                .await
                .map_err(|_| InferenceError::Storage)?)
    {
        return Err(InferenceError::Forbidden);
    }
    if step == WorkStep::Synthesis {
        validate_synthesis_publication(transaction, claim.work_id, &active).await?;
    }
    let planning_limits = if step == WorkStep::Planning {
        if !valid_dispatch_source_in(transaction, claim.work_id, claim.attempt_id)
            .await
            .map_err(|_| InferenceError::Storage)?
        {
            return Err(InferenceError::Forbidden);
        }
        Some(frozen_plan_limits(&active.identity).map_err(|_| InferenceError::Forbidden)?)
    } else {
        None
    };
    let leaf = if let Some((root, _)) = &parent {
        let expected = active
            .identity
            .get("plan_tools")
            .cloned()
            .unwrap_or_else(|| json!([]));
        if root.selected_tools != expected {
            return Err(InferenceError::Forbidden);
        }
        Some(LeafTools {
            tracked: root.tracked_leaf,
            tools: super::native_plan::reads::select(root.catalogue.as_ref(), &expected)?,
        })
    } else {
        None
    };
    if active.synthesis_children.is_some()
        && (!(active.chat_linked || active.forced_execution || active.identity.get("retry_dispatch").is_some())
            || !super::native_text::delegation::synthesis(
                transaction, claim.work_id, claim.attempt_id, active.chat_linked,
            )
            .await
            .map_err(|_| InferenceError::Storage)?)
    {
        return Err(InferenceError::Forbidden);
    }
    check_lease(transaction, active.lease_until).await?;
    Ok(WorkAuthority {
        requester_user_id: active.child.requester_user_id,
        agent_manager: active.agent_manager,
        messenger_connection_id: active.messenger_connection_id,
        has_checkpoint: active.has_checkpoint,
        recovery_requested: active.recovery_requested,
        process_activity:active.process_activity,
        goal_review:active.goal_review,
        lease_token: active.lease_token,
        lease_until: active.lease_until,
        request_limit: claim.request_limit,
        correlation_ref: format!("work:{}:attempt:{}", claim.work_id, claim.attempt_id),
        phase_inference_id,
        planning_limits,
        text_only: active.synthesis_children.is_some() || active.identity["native_text_only"] == true
            || leaf
                .as_ref()
                .is_some_and(|l| !l.tracked && l.tools.is_empty()),
        leaf,
    })
}

fn forced_execution_identity_matches(claim: &WorkClaim, identity: &Value) -> bool {
    identity["schema_version"] == "galaris.agent-run-identity/v1"
        && identity["native_exec_forced"] == true
        && identity["work_id"] == json!(claim.work_id)
        && identity["attempt_id"] == json!(claim.attempt_id)
        && matches_execution_profile(claim, identity)
}

fn matches_execution_profile(claim: &WorkClaim, identity: &Value) -> bool {
    matches!(
        (
            identity["effort"].as_str(),
            claim.executor_profile_effort.as_deref()
        ),
        (Some("standard" | "high"), Some("standard")) | (Some("high"), Some("high"))
    )
}

/// Bind delegated Work work to the exact durable Chat acceptance. Once Chat
/// admits a Work, its selected role is evidence of that decision. Revoking
/// Chat access may prevent later Messenger delivery without changing the
/// accepted work's Work lease or authority.
pub(in crate::app::work) async fn valid_chat_work_source_in(
    transaction: &mut Transaction<'_, Postgres>,
    work_id: Uuid,
    attempt_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let source = sqlx::query_as::<_, (i32,i32,Option<Uuid>)>(
        concat!(r#"SELECT t.agent_id,t.requester_user_id,t.contact_memory_item_id
            FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
            JOIN public.conversation_work_links l ON l.work_id=t.id
            JOIN public.conversation_rounds r ON r.id=l.round_id
            JOIN public.conversation_round_messages i ON i.round_id=r.id AND i.role='input' AND i.sequence=1
            JOIN public.messenger_messages m ON m.id=i.message_id AND m.id=t.messenger_message_id
            JOIN public.messenger_rooms room ON room.id=r.room_id AND room.id=m.messenger_room_id
            JOIN public.connections c ON c.id=room.connection_id AND c.id=m.connection_id
            JOIN public.services s ON s.id=c.service_id AND s.id=m.service_id AND s.code='chat'
            JOIN public.messenger_users sender ON sender.id=m.sender_messenger_user_id
            JOIN public.conversation_round_attempts prepared
                ON prepared.round_id=r.id AND prepared.attempt_number=r.attempt_count
            JOIN public.llm_inferences inference ON inference.id=prepared.id
            JOIN public.llm_inference_attempts receipt
                ON receipt.inference_id=inference.id AND receipt.number=inference.generation
            WHERE t.id=$1 AND a.id=$2 AND t.lease_owner=$3 AND a.worker_id=$3
              AND a.data->'native_chat_work_link'=to_jsonb(l.id) AND a.data ? 'native_chat_work_role_id'
              AND t.data->>'conversation_action_key'=l.action_key
              AND t.data->'conversation_round_id'=to_jsonb(r.id) AND t.data->'message_id'=to_jsonb(m.id)
              AND t.data->>'origin'='conversation' AND jsonb_typeof(t.data#>'{execution_scope,grants}')='array'
              AND t.data#>'{execution_scope,source_work_id}'=to_jsonb(t.id)
              AND t.data#>'{execution_scope,delivery_owner_work_id}'=to_jsonb(t.id)
              AND t.parent_id IS NULL AND t.requester_agent_id IS NULL
              AND ((t.source_work_id IS NULL AND NOT starts_with(l.action_key,'replace:'))
                OR (starts_with(l.action_key,'replace:') AND t.data#>>'{_replacement,state}'='confirmed'
                    AND t.data#>>'{_replacement,action_key}'=l.action_key
                    AND EXISTS(SELECT FROM public.work old WHERE old.id=t.source_work_id
                        AND old.agent_id=t.agent_id AND old.requester_user_id=t.requester_user_id
                        AND old.message_group_id=t.message_group_id AND old.messenger_connection_id=t.messenger_connection_id
                        AND old.contact_memory_item_id IS NOT DISTINCT FROM t.contact_memory_item_id
                        AND old.data->'_replacement_successor'=to_jsonb(t.id)
                        AND t.data->'_replacement'=jsonb_build_object('state','confirmed','completed',old.status='SUCCESS',
                            'action_key',l.action_key,'lease_token',null,'run',old.data->'_agent_run_identity')
                        AND old.deleted_at IS NULL AND old.status IN ('SUCCESS','ERROR') AND old.lease_token IS NULL
                        AND old.lease_expires_at IS NULL AND old.next_attempt_at IS NULL AND old.project_task_id IS NULL
                        AND NOT old.cancel_requested AND NOT old.paused AND old.message_platform='internal'
                        AND old.parent_id IS NULL AND old.plan IS NULL AND old.goal_id IS NULL
                        AND NOT EXISTS(SELECT FROM public.work child WHERE child.parent_id=old.id)
                        FOR SHARE OF old)))
              AND t.goal_id IS NULL AND t.topic_id IS NOT DISTINCT FROM r.topic_id
              AND t.contact_memory_item_id IS NOT DISTINCT FROM r.contact_memory_item_id
              AND t.contact_memory_item_id IS NOT DISTINCT FROM m.contact_memory_item_id
              AND NOT t.ai AND NOT t.auto_approve
              AND (t.execution_result IS NULL OR (
                   t.status='DISPATCH' AND t.lease_token IS NULL AND a.status='WAITING_CHILDREN'
                   AND a.attempt_number=t.attempt_count AND a.data ? 'native_text'
                   AND t.data#>'{native_retry,previous_attempt}'=to_jsonb(a.id)
                   AND t.execution_result=a.data->'native_child_result'
                   AND t.execution_result->>'disposition'='waiting_for_children') OR (
                   t.status='DISPATCH' AND t.paused AND t.lease_token IS NULL
                   AND a.status='WAITING_APPROVAL' AND a.attempt_number=t.attempt_count
                   AND a.data ? 'native_runtime_grant' AND a.data ? 'native_external'
                   AND t.execution_result->>'disposition'='waiting_for_authorization'
                   AND t.execution_result->'authorization_requests'=a.data->'native_runtime_wait'))
              AND (t.messages IS NULL OR t.messages='[]'::jsonb)
              AND c.id=t.messenger_connection_id AND c.agent_id=t.agent_id
              AND t.message_platform='internal' AND t.message_group_id=r.room_id::text
              AND room.kind='direct' AND room.conversation_type='text'
              AND r.requester_user_id=t.requester_user_id AND r.driver_code='internal'
              AND m.requester_user_id=t.requester_user_id AND m.platform='internal' AND m.direction='inbound'
              AND m.status='admitted' AND m.deleted_at IS NULL
              AND sender.galaris_user_id=t.requester_user_id AND sender.service_id=c.service_id
              AND sender.id=m.messenger_user_id AND sender.external_id=m.user_id AND NOT sender.is_ai
              AND inference.status='completed' AND receipt.status='completed' AND receipt.completed_at IS NOT NULL
              AND inference.requester_user_id=t.requester_user_id
              AND inference.request#>'{origin,round_id}'=to_jsonb(r.id)
              AND inference.authority->>'source_kind'='conversation'
              AND ((prepared.worker_id=$4 AND l.action_key ~ '^direct-submit:[0-9a-f]{32}$'
              AND inference.request->>'purpose'='conversation.work_objective'
              AND (inference.authority#>>'{origin_claim,topic_id}') IS NOT DISTINCT FROM "#,
              crate::app::dream::live::topic_at_admission!("r.topic_id", "m.id", "r.id"), r#"::text
              AND (inference.authority#>>'{origin_claim,contact}') IS NOT DISTINCT FROM r.contact_memory_item_id::text
              AND inference.authority#>>'{origin_claim,kind}'='work_objective'
              AND inference.authority#>'{origin_claim,input_id}'=to_jsonb(m.id)
              AND inference.authority#>'{origin_claim,role_id}'=a.data->'native_chat_work_role_id'
              AND inference.authority#>'{origin_claim,effort}'=COALESCE(to_jsonb(t.forced_effort),'null'::jsonb)
              AND (inference.authority#>'{origin_claim,external_target}')
                    IS NOT DISTINCT FROM (a.data#>'{native_external,target}')
              AND inference.authority#>'{origin_claim,round,round_id}'=to_jsonb(r.id)
              AND inference.authority#>'{origin_claim,round,attempt_id}'=to_jsonb(prepared.id)
              AND inference.authority#>'{origin_claim,round,lease_token}'=to_jsonb(prepared.lease_token)
              ) OR (prepared.worker_id=$5 AND l.action_key ~ '^(submit|replace):[0-9a-f]{32}$'
                AND inference.request->>'purpose'='conversation.text'
                AND inference.authority#>>'{origin_claim,kind}'='round'
                AND inference.authority#>'{origin_claim,round_id}'=to_jsonb(r.id)
                AND inference.authority#>'{origin_claim,attempt_id}'=to_jsonb(prepared.id)
                AND inference.authority#>'{origin_claim,lease_token}'=to_jsonb(prepared.lease_token)
                AND inference.authority#>'{origin_claim,agent_id}'=to_jsonb(t.agent_id)
                AND a.data->'native_chat_work_role_id'='null'::jsonb AND NOT a.data ? 'native_external'
                AND r.status='SUCCEEDED' AND r.control_action IS NULL
                AND prepared.inference_admission->'native_effect'='true'::jsonb
                AND prepared.inference_admission->'native_submissions'->(t.id::text)=t.data#>'{native_chat_submission,operation}'
                AND t.data#>>'{native_chat_submission,source_digest}'=encode(sha256(convert_to(m.text,'UTF8')),'hex')
                AND t.data#>>'{native_chat_submission,label}'=t.label
                AND t.data#>>'{native_chat_submission,route}' IS NOT DISTINCT FROM t.forced_route
                AND t.forced_effort IS NOT DISTINCT FROM (CASE WHEN t.forced_route='PLAN' THEN 'high' END)
              ))
              AND ((r.status IN ('PREPARING','RUNNING') AND r.lease_owner=$4 AND NOT r.effect_started
                    AND r.lease_token=prepared.lease_token AND receipt.completed_at<r.lease_expires_at
                    AND r.control_action IS NULL AND prepared.status='CLAIMED' AND i.consumed_at IS NULL)
                   OR (r.status='SUCCEEDED' AND r.delivery_state='DELIVERED' AND r.effect_started
                       AND prepared.status='SUCCESS' AND receipt.completed_at<=prepared.finished_at
                       AND i.consumed_at>=receipt.completed_at
                       AND (prepared.worker_id=$5 OR r.execution_result#>'{metadata,deterministic_control}'='true'::jsonb)
                       AND EXISTS (
                           SELECT FROM public.conversation_round_messages output
                           JOIN public.messenger_messages ack ON ack.id=output.message_id AND ack.messenger_room_id=r.room_id
                           WHERE output.round_id=r.id AND output.role='output' AND output.response_sequence=1
                             AND output.sequence=1 AND ack.platform='internal' AND ack.direction='outbound'
                             AND ack.remote_message_id='standalone-round:'||r.id::text
                       )))
        FOR SHARE OF r,m"#),
    )
    .bind(work_id)
    .bind(attempt_id)
    .bind(NATIVE_TEXT_WORKER)
    .bind(crate::app::conversation::work_command::worker::WORKER)
    .bind(crate::app::conversation::execution::NATIVE_TEXT_WORKER)
    .fetch_optional(&mut **transaction)
    .await?;
    match source {
        None => Ok(false),
        Some((_, _, None)) => Ok(true),
        Some((agent, user, Some(contact))) =>
            crate::app::contact::reference::matches_chat_identity(transaction, agent, user, contact).await,
    }
}

/// Admission and Chat delivery must agree on the failed attempt being retried.
/// A tool journal can only continue from its sealed recovery, never a fresh turn.
pub(crate) async fn valid_chat_retry_in(
    transaction: &mut Transaction<'_, Postgres>,
    work_id: Uuid,
    attempt_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
            SELECT FROM public.work w JOIN public.agents agent ON agent.id=w.agent_id
            JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
            JOIN public.work_attempts p ON p.work_id=w.id AND p.attempt_number=a.attempt_number-1
            JOIN public.llm_inferences i ON i.id=CASE WHEN pg_input_is_valid(p.data#>>'{native_text,inference_id}','uuid')
                THEN (p.data#>>'{native_text,inference_id}')::uuid END
            WHERE w.id=$1 AND a.id=$2 AND a.worker_id=$3 AND a.phase='DISPATCH'
              AND w.message_platform='internal' AND w.requester_user_id=agent.user_id
              AND w.project_task_id IS NULL AND w.goal_id IS NULL AND w.source_work_id IS NULL
              AND a.data#>'{agent_run,retry_dispatch}'=w.dispatch_result#>'{decision_inference,inference_id}'
              AND p.worker_id=$3 AND p.phase='DISPATCH' AND p.status='ERROR' AND p.finished_at IS NOT NULL
              AND p.data->'native_chat_work_link'=a.data->'native_chat_work_link'
              AND p.data->'native_chat_work_role_id'=a.data->'native_chat_work_role_id'
              AND p.data#>'{native_text,claim,run_id}'=a.data#>'{native_text,claim,run_id}'
              AND p.data#>'{native_text,claim,driver}'=a.data#>'{native_text,claim,driver}'
              AND to_jsonb(p.id)=a.data->'native_retry_of' AND NOT p.data ? 'native_pending_effect'
              AND i.authority#>'{origin_claim,claim}'=p.data#>'{native_text,claim}'
              AND i.authority#>'{origin_claim,lease_token}'=to_jsonb(p.lease_token)
              AND p.data #> ARRAY['agent_inference_receipts',i.id::text]=jsonb_build_object(
                   'run_id',i.request->'run_id','status',i.status)
              AND ((i.status='interrupted' AND to_jsonb(p.id)=a.data->'native_restore_from'
                    AND a.data#>'{native_tools,effects}' @> (p.data#>'{native_tools,effects}'))
                OR (i.status IN ('failed','interrupted') AND NOT a.data ? 'native_restore_from'
                    AND NOT p.data ?| ARRAY['agent_checkpoint','native_tools','native_wait','native_mutations',
                                           'native_children','native_synthesis_children','native_restore_from']
                    AND NOT EXISTS (SELECT FROM public.llm_calls c WHERE c.work_attempt_id=p.id
                      AND (c.status='running' OR c.tool_calls<>'[]'::jsonb
                           OR c.finish_reason IN ('tool_use','pause_turn')))))
        )"#,
    )
    .bind(work_id)
    .bind(attempt_id)
    .bind(NATIVE_TEXT_WORKER)
    .fetch_one(&mut **transaction)
    .await
}

/// A bare Chat Work reserves a real CREATE dispatch. Execution or planning
/// binds to that acknowledged decision under its own attempt and lease.
async fn valid_chat_dispatch_in(
    transaction: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
    step: WorkStep,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
            SELECT FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
            WHERE t.id=$1 AND a.id=$2 AND a.worker_id=$3 AND a.attempt_number=t.attempt_count
              AND a.data#>>'{agent_run,schema_version}'='galaris.agent-run-identity/v1'
              AND a.data#>'{agent_run,work_id}'=to_jsonb(t.id)
              AND a.data#>'{agent_run,attempt_id}'=to_jsonb(a.id)
              AND NOT EXISTS (SELECT FROM public.work_attempts newer WHERE newer.work_id=t.id
                              AND newer.attempt_number>a.attempt_number)
              AND t.plan IS NULL
              AND (($4='planning' AND t.forced_route='PLAN' AND a.phase='PLAN'
                     AND a.data->'native_plan_forced'='true'::jsonb
                     AND a.data#>'{agent_run,effort}'=to_jsonb(t.effort)
                     AND EXISTS(SELECT FROM public.work_attempts dispatch
                        WHERE dispatch.work_id=t.id AND dispatch.attempt_number=1
                        AND dispatch.data->'native_chat_work_link'=a.data->'native_chat_work_link'
                        AND dispatch.data->'native_chat_work_role_id'=a.data->'native_chat_work_role_id'))
                OR (((t.forced_route IS NULL AND (t.forced_effort IS NULL OR t.forced_effort='high'))
                     OR (t.forced_route='EXEC' AND t.forced_effort IS NULL))
                 AND ($4='dispatch' OR ((t.forced_route IS NULL OR t.forced_route=t.dispatch_result#>>'{decision,route}')
                     AND (t.forced_effort IS NULL OR t.forced_effort=t.effort)))
                 AND (($4='dispatch' AND to_jsonb(a.attempt_number)=COALESCE(t.data->'native_dispatch_number','1'::jsonb)
                    AND a.phase='CREATE' AND t.dispatch_result IS NULL
                    AND a.data#>'{native_text,inference_id}'=a.data#>'{agent_run,dispatch_inference_id}')
                   OR ((($4='execute' AND a.data ? 'native_retry_of' AND NOT a.data ? 'native_synthesis_children')
                        OR to_jsonb(a.attempt_number-CASE WHEN ($4='planning' AND a.data ? 'native_planner_resume')
                             OR ($4='execute' AND a.data ? 'native_synthesis_children') THEN 2 ELSE 1 END)
                           =COALESCE(t.data->'native_dispatch_number','1'::jsonb))
                       AND a.data#>'{agent_run,effort}'=to_jsonb(t.effort)
                       AND (($4='execute' AND a.phase='DISPATCH' AND t.effort IN ('standard','high')
                             AND t.dispatch_result#>'{decision,route}'='"EXEC"'::jsonb
                             AND a.data#>'{native_text,inference_id}'=a.data#>'{agent_run,execution_inference_id}')
                            OR ($4='planning' AND a.phase='PLAN' AND t.effort='high'
                                AND a.data->'native_plan_workflow'='true'::jsonb
                                AND t.dispatch_result#>'{decision,route}'='"PLAN"'::jsonb))
                       AND t.dispatch_result @> '{"success":true,"driver_code":"internal"}'::jsonb
                           AND (t.dispatch_result#>>'{decision,organization}'='direct' OR (t.data->>'organization'='tracked' AND t.dispatch_result#>>'{decision,organization}'='tracked'))
                       AND t.dispatch_result#>'{decision,effort}'=to_jsonb(t.effort)
                       AND t.dispatch_result#>'{decision,clarification_questions}'='[]'::jsonb
                       AND EXISTS (
                           SELECT FROM public.work_attempts dispatch
                           WHERE dispatch.work_id=t.id AND dispatch.worker_id=$3
                             AND to_jsonb(dispatch.attempt_number)=COALESCE(t.data->'native_dispatch_number','1'::jsonb)
                             AND dispatch.phase='CREATE' AND dispatch.status='SUCCESS'
                             AND dispatch.finished_at IS NOT NULL AND NOT dispatch.retryable
                             AND dispatch.data->'native_chat_work_link'=a.data->'native_chat_work_link'
                             AND dispatch.data->'native_chat_work_role_id'=a.data->'native_chat_work_role_id'
                             AND dispatch.data#>>'{agent_run,work_step}'='dispatch'
                             AND t.dispatch_result#>'{decision_inference,inference_id}'=dispatch.data#>'{native_text,inference_id}'
                             AND t.dispatch_result#>'{decision_inference,inference_id}'=dispatch.data#>'{agent_run,dispatch_inference_id}'
                             AND t.dispatch_result#>'{decision_inference,run_id}'=dispatch.data#>'{agent_run,request_run_id}'
                             AND dispatch.data #> ARRAY['agent_inference_receipts',
                                 t.dispatch_result#>>'{decision_inference,inference_id}'] = jsonb_build_object(
                                     'run_id',t.dispatch_result#>'{decision_inference,run_id}','status','completed')
                       )))))
        )"#,
    )
    .bind(claim.work_id)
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
    claim: &WorkClaim,
    chat_linked: bool,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
            SELECT FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
            JOIN public.work_attempts dispatch ON dispatch.work_id=t.id
              AND ((to_jsonb(dispatch.attempt_number)=COALESCE(t.data->'native_dispatch_number','1'::jsonb)
                   AND (dispatch.attempt_number=1 OR (NOT $5
                       AND NOT dispatch.data ? 'native_legacy_dispatch'
                       AND dispatch.data->'native_restart'=to_jsonb(dispatch.attempt_number)))) OR (
                   dispatch.attempt_number IN (2,3) AND $4='internal' AND NOT $5
                   AND NOT t.ai AND t.project_task_id IS NULL AND t.source_work_id IS NULL
                   AND t.requester_user_id=t.created_by AND t.effort='standard'
                   AND t.data->'native_dispatch_number'=to_jsonb(dispatch.attempt_number)
                   AND dispatch.data#>'{native_legacy_dispatch,user}'=to_jsonb(t.requester_user_id)
                   AND dispatch.data#>'{native_legacy_dispatch,agent}'=to_jsonb(t.agent_id)
                   AND dispatch.data#>'{native_legacy_dispatch,scope}'=t.data->'execution_scope'
                   AND jsonb_typeof(t.data#>'{execution_scope,grants}')='array'
                   AND EXISTS (SELECT FROM public.work_attempts prior WHERE prior.work_id=t.id
                       AND prior.attempt_number=dispatch.attempt_number-1 AND prior.worker_id<>$3
                       AND prior.status IN ('SUCCESS','RETRY') AND prior.finished_at IS NOT NULL
                       AND prior.cost=0 AND to_jsonb(prior.id)=dispatch.data#>'{native_legacy_dispatch,previous}')))
            WHERE t.id=$1 AND a.id=$2 AND t.lease_owner=$3 AND a.worker_id=$3
              AND a.attempt_number=t.attempt_count AND a.phase='DISPATCH'
              AND (a.attempt_number=dispatch.attempt_number+1 OR (a.attempt_number>dispatch.attempt_number+1 AND NOT $5
                    AND EXISTS (SELECT FROM public.work_attempts p WHERE p.work_id=t.id
                        AND p.attempt_number=a.attempt_number-1 AND p.worker_id=$3
                        AND (p.status='ERROR' OR (p.status='CANCELLED' AND p.data ? 'native_pause_by')
                            OR (p.status='WAITING_CHILDREN' AND p.data ? 'native_tools'
                              AND p.data->'native_children'=a.data->'native_synthesis_children'
                              AND p.data->>'native_parent_objective'=t.objective
                              AND p.data#>'{agent_run,request_run_id}'=a.data#>'{agent_run,request_run_id}')
                            OR (p.status='SUCCESS' AND p.data ? 'native_input' AND t.data->'native_process_activity'='true' AND (
                              (p.data->'native_input'=t.data#>'{input_request,key}'
                               AND t.data#>>'{input_request,status}'='delivered' AND t.data#>'{input_request,consumed}'='true')
                              OR (p.data->'native_input'=t.data#>'{input_request,previous}'
                               AND t.data#>>'{input_request,status}'='pending'
                               AND t.data#>'{input_request,request_run_id}'=a.data#>'{agent_run,request_run_id}'))
                              AND p.data#>'{agent_run,request_run_id}'=a.data#>'{agent_run,request_run_id}')
                            OR (p.status='WAITING_APPROVAL' AND p.data ? 'native_wait' AND a.data ? 'native_approval_of'
                              AND p.data#>'{agent_run,request_run_id}'=a.data#>'{agent_run,request_run_id}')) AND p.finished_at IS NOT NULL AND p.phase='DISPATCH'
                        AND p.data->'native_exec_forced'='true'::jsonb
                        AND NOT p.data ? 'native_pending_effect'
                        AND ($4='internal' OR ($4='claude_embedded'
                          AND p.status IN ('SUCCESS','WAITING_CHILDREN')
                          AND p.data#>>'{native_text,claim,driver}'=$4
                          AND (p.data#>'{native_text,claim}')-'attempt_id'=(a.data#>'{native_text,claim}')-'attempt_id'
                          AND NOT (a.data ?| ARRAY['native_wait','agent_checkpoint'])
                          AND (NOT (a.data ?| ARRAY['native_tools','native_mutations'])
                            -- An answered Process activity continues on the same
                            -- driver. Its new tool receipt is written before the
                            -- next authority check. Never inherit an old effect.
                            OR (p.status='SUCCESS' AND t.data->'native_process_activity'='true'
                              AND p.data->'native_input'=CASE WHEN t.data#>>'{input_request,status}'='pending'
                                    THEN t.data#>'{input_request,previous}' ELSE t.data#>'{input_request,key}' END
                              AND p.data#>>'{native_tools,effects,-1,tool_name}'='process_activity_question'
                              AND p.data#>'{native_tools,effects,-1,rejected}'='false'
                              AND NOT (a.data ?| ARRAY['native_restore_from','native_synthesis_children'])
                              AND NOT EXISTS (SELECT FROM jsonb_object_keys(a.data->'native_mutations') AS m(receipt_id)
                                  WHERE (p.data->'native_mutations') ? m.receipt_id))))
                          OR ($4='claude_embedded' AND p.status='CANCELLED' AND p.data ? 'native_pause_by'
                          AND p.data#>>'{native_text,claim,driver}'=$4
                          AND (p.data#>'{native_text,claim}')-'attempt_id'=(a.data#>'{native_text,claim}')-'attempt_id'
                          AND NOT (p.data ?| ARRAY['native_wait','agent_checkpoint','native_children'])
                          AND ((NOT (p.data ?| ARRAY['native_tools','native_mutations']) AND NOT a.data ? 'native_restore_from')
                            OR (a.data->'native_restore_from'=to_jsonb(p.id)
                              AND p.data#>'{native_tools,effects,0}' IS NOT NULL
                              AND a.data#>'{native_tools,effects}' @> (p.data#>'{native_tools,effects}'))))
                          OR ($4='claude_embedded' AND p.status='ERROR'
                          AND p.data#>>'{native_text,claim,driver}'=$4
                          AND p.data#>'{native_text,claim,run_id}'=a.data#>'{native_text,claim,run_id}'
                          AND p.data#>'{native_text,claim,model_id}'=a.data#>'{native_text,claim,model_id}'
                          AND p.data#>'{native_text,claim,request_limit}'=a.data#>'{native_text,claim,request_limit}'
                          AND NOT (p.data ?| ARRAY['native_tools','agent_checkpoint','native_mutations','native_wait'])
                          AND NOT EXISTS (SELECT FROM public.llm_calls c WHERE c.work_attempt_id=p.id
                             AND (c.status='running' OR c.tool_calls<>'[]'::jsonb
                                  OR c.finish_reason IN ('tool_use','pause_turn')))))
                        AND (p.data->'native_text_only') IS NOT DISTINCT FROM (a.data->'native_text_only')
                        AND (p.data#>'{agent_run,native_text_only}') IS NOT DISTINCT FROM (a.data#>'{agent_run,native_text_only}')
                        AND a.data->'native_retry_of'=to_jsonb(p.id))))
              AND NOT EXISTS (SELECT FROM public.work_attempts newer WHERE newer.work_id=t.id
                              AND newer.attempt_number>a.attempt_number)
              AND (((t.forced_route='EXEC' OR (t.forced_route IS NULL AND t.forced_effort='standard'))
                    AND t.forced_effort IN ('standard','high')
                    AND t.effort=t.forced_effort AND NOT (dispatch.data ? 'native_text_only')
                    AND NOT (a.data ? 'native_text_only' OR (a.data->'agent_run') ? 'native_text_only'))
                 OR ($4 IN ('internal','claude_embedded') AND (t.forced_route IS NULL OR t.forced_route='EXEC')
                    AND t.effort=coalesce(t.forced_effort,'standard')
                    AND jsonb_typeof(t.data#>'{execution_scope,grants}')='array'
                    AND dispatch.data->'native_text_only'='true'::jsonb
                    AND a.data->'native_text_only'='true'::jsonb
                    AND a.data#>'{agent_run,native_text_only}'='true'::jsonb
                    AND t.dispatch_result->'policy_notes'='["Dispatcher model not configured"]'::jsonb))
              AND a.data#>'{agent_run,effort}'=to_jsonb(t.effort)
              AND NOT t.auto_approve AND t.parent_id IS NULL AND (t.source_work_id IS NULL
                   OR (t.ai AND t.data->'native_process_activity'='true' AND NOT $5)
                 OR ($5 AND a.data ? 'native_chat_work_link' AND t.data->'_replacement'->>'state'='confirmed'))
              AND t.goal_id IS NULL AND ((t.contact_memory_item_id IS NULL) OR $5)
              AND t.requester_user_id IS NOT NULL
              AND ((t.ai AND t.data->'native_process_activity'='true' AND t.requester_agent_id IS NOT NULL
                    AND t.message_platform IS NULL AND t.messenger_message_id IS NULL AND t.messenger_connection_id IS NULL AND NOT $5)
                 OR (t.requester_agent_id IS NULL AND ((t.ai AND t.message_platform='openai' AND t.data ? 'native_openai' AND NOT $5)
                   OR (($5 OR (t.messenger_connection_id IS NULL AND t.messenger_message_id IS NULL
                    AND t.message_platform IS NULL AND t.message_group_id IS NULL
                    AND NOT (a.data ?| ARRAY['native_chat_work_link','native_chat_work_role_id'])))
                   AND (t.messages IS NULL OR t.messages='[]'::jsonb)))))
              AND t.plan IS NULL AND t.execution_result IS NULL
              AND a.data->'native_exec_forced'='true'::jsonb
              AND t.dispatch_result @> '{"success":true,"cost":0,
                 "decision_inference":null,"decision":{"route":"EXEC","organization":"direct"}}'::jsonb
              AND (t.dispatch_result->>'driver_code'=$4
                   -- Only an answered Process question may transfer this execution
                   -- from the embedded SDK to Rig. Its run and budget stay fixed.
                   OR ($4='internal' AND t.dispatch_result->>'driver_code'='claude_embedded'
                       AND t.ai AND t.data->'native_process_activity'='true' AND NOT $5
                       AND NOT (a.data ? 'native_synthesis_children')
                       AND EXISTS (SELECT FROM public.work_attempts p
                          WHERE p.work_id=t.id AND p.attempt_number=a.attempt_number-1 AND p.status='SUCCESS'
                            AND a.data->'native_retry_of'=to_jsonb(p.id)
                            AND p.data->'native_input'=CASE WHEN t.data#>>'{input_request,status}'='pending'
                                    THEN t.data#>'{input_request,previous}' ELSE t.data#>'{input_request,key}' END
                            AND p.data#>>'{native_tools,effects,-1,tool_name}'='process_activity_question'
                            AND p.data#>'{native_tools,effects,-1,rejected}'='false'
                            AND p.data#>>'{native_text,claim,driver}'='claude_embedded'
                            AND (p.data#>'{native_text,claim}')-'driver'-'attempt_id'
                                =(a.data#>'{native_text,claim}')-'driver'-'attempt_id'))
                   OR ($4='internal' AND t.dispatch_result->>'driver_code'='claude_embedded'
                       AND a.data ? 'native_synthesis_children'
                       AND EXISTS (SELECT FROM public.work_attempts p
                          WHERE p.work_id=t.id AND p.attempt_number=a.attempt_number-1
                            AND p.status='WAITING_CHILDREN' AND p.data#>>'{native_text,claim,driver}'='claude_embedded'
                            AND p.data->'native_children'=a.data->'native_synthesis_children'
                            AND a.data->'native_retry_of'=to_jsonb(p.id))))
              AND t.dispatch_result#>'{decision,effort}'=to_jsonb(t.effort)
              AND t.dispatch_result#>'{decision,clarification_questions}'='[]'::jsonb
              AND dispatch.worker_id=$3 AND dispatch.phase='CREATE' AND dispatch.status='SUCCESS'
              AND dispatch.finished_at IS NOT NULL AND NOT dispatch.retryable AND dispatch.cost=0
              AND dispatch.data->'native_exec_forced'='true'::jsonb
              AND NOT (dispatch.data ?| ARRAY['agent_run','native_text'])
            FOR SHARE OF dispatch
        )"#,
    )
    .bind(claim.work_id)
    .bind(claim.attempt_id)
    .bind(NATIVE_TEXT_WORKER)
    .bind(claim.driver.code())
    .bind(chat_linked)
    .fetch_one(&mut **transaction)
    .await
}

async fn validate_synthesis_publication(
    transaction: &mut Transaction<'_, Postgres>,
    work_id: Uuid,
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
    if evidence.work_id != work_id {
        return Err(InferenceError::Forbidden);
    }
    // Both attempts must name the same private synthesis reservation. Hold the
    // archived source row through physical admission as well as the live root.
    let archived = sqlx::query_as::<_, ArchivedPlanning>(
        "SELECT lease_token AS archived_lease_token, data->'agent_run' AS archived_identity,
                data->'native_plan_publication' AS archived_publication,
                data->'native_plan_progress' AS archived_progress
         FROM public.work_attempts
         WHERE work_id=$1 AND id=$2 AND worker_id=$3 AND attempt_number=$4 - 1 -
            CASE WHEN data#>>'{native_plan_recovery,status}'='replan' THEN 1 ELSE 0 END
           AND phase='PLAN' AND status='SUCCESS' AND finished_at IS NOT NULL
           AND data->'native_plan_synthesis'=$5::jsonb
         FOR SHARE",
    )
    .bind(work_id)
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
        && !valid_chat_work_source_in(transaction, work_id, evidence.attempt_id)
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

fn step_matches_identity(claim: &WorkClaim, identity: &Value, step: WorkStep) -> bool {
    match step {
        WorkStep::Execute => identity
            .get("work_step")
            .is_none_or(|value| value.as_str() == Some("execute")),
        WorkStep::Synthesis => {
            claim.driver == WorkDriver::Internal
                && identity["work_step"] == "synthesis"
                && identity["work_id"] == serde_json::json!(claim.work_id)
                && identity["attempt_id"] == serde_json::json!(claim.attempt_id)
                && claim.request_limit.is_some_and(|n| n > 0)
                && identity["request_limit"] == json!(claim.request_limit)
                && claim.executor_profile_effort.as_deref() == Some("high")
        }
        WorkStep::Dispatch => {
            claim.driver == WorkDriver::Internal
                && identity["work_step"].as_str() == Some("dispatch")
                && identity["work_id"] == serde_json::json!(claim.work_id)
                && identity["attempt_id"] == serde_json::json!(claim.attempt_id)
                && claim.request_limit.is_some_and(|n| n > 0)
                && identity["request_limit"] == json!(claim.request_limit)
        }
        WorkStep::PlanningRecovery => {
            claim.driver == WorkDriver::Internal
                && claim.request_limit.is_some_and(|n| n > 0)
                && identity["request_limit"] == json!(claim.request_limit)
                && claim.executor_profile_effort.as_deref() == Some("high")
                && identity["work_step"] == "planning_recovery"
                && identity["effort"] == "high"
                && identity["work_id"] == json!(claim.work_id)
                && identity["attempt_id"] == json!(claim.attempt_id)
                && identity["schema_version"] == "galaris.agent-run-identity/v1"
        }
        WorkStep::Planning => {
            claim.driver == WorkDriver::Internal
                && claim.executor_profile_effort.as_deref() == Some("high")
                && identity["effort"] == "high"
                && identity["schema_version"] == "galaris.agent-run-identity/v1"
                && identity["work_step"] == "planning"
                && identity["work_id"] == serde_json::json!(claim.work_id)
                && identity["attempt_id"] == serde_json::json!(claim.attempt_id)
                && claim.request_limit.is_some_and(|n| n > 0)
                && identity["request_limit"] == json!(claim.request_limit)
        }
    }
}

fn matches_binding(claim: &WorkClaim, identity: &Value) -> bool {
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

fn checkpoint_blocks(claim: &WorkClaim, checkpoint: Option<&Value>) -> bool {
    let run_id = claim.run_id.to_string();
    checkpoint.is_some_and(|checkpoint| {
        checkpoint["request_run_id"].as_str() == Some(run_id.as_str())
            && match checkpoint["status"].as_str() {
                Some("waiting_for_children" | "waiting_for_console_receipt") => true,
                Some("waiting_for_authorization") => claim.driver == WorkDriver::ClaudeEmbedded,
                _ => false,
            }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::harness::{
            contracts::{ModelParameters, PromptMessage},
            structured_output::StructuredOutputSpec,
        },
        core::{database, settings::Settings},
    };
    use serde_json::json;
    use sqlx::Acquire;

    #[tokio::test]
    #[ignore = "requires the synchronized disposable Rust integration database"]
    async fn postgres_work_forced_execution_needs_both_attempts_and_the_exact_driver()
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
        let claim = WorkClaim {
            work_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            agent_id,
            model_id: 7,
            model_code: "synthetic-standard".into(),
            reasoning_effort: None,
            executor_profile_effort: Some("standard".into()),
            request_limit: Some(5),
            driver: WorkDriver::ClaudeEmbedded,
        };
        let inference_id = Uuid::new_v4();
        let lease = Uuid::new_v4();
        let identity = json!({
            "schema_version":"galaris.agent-run-identity/v1",
            "native_exec_forced":true,"effort":"high","execution_inference_id":inference_id,
            "work_id":claim.work_id,"attempt_id":claim.attempt_id,"request_run_id":claim.run_id,
            "driver_code":claim.driver,"model_id":claim.model_id,"model_code":claim.model_code,
            "reasoning_effort":null,"executor_profile_effort":"standard","request_limit":5,
        });
        let decision = json!({
            "success":true,"driver_code":claim.driver,"cost":0,"decision_inference":null,
            "decision":{"route":"EXEC","effort":"high","organization":"direct","clarification_questions":[]},
        });
        sqlx::query(
            "INSERT INTO public.work
                (id,label,status,effort,forced_route,forced_effort,ai,cost,agent_id,requester_user_id,
                 attempt_count,lease_owner,lease_token,lease_expires_at,dispatch_result,data)
             VALUES($1,'Synthetic forced execution','EXEC','high','EXEC','high',false,0,$2,$3,2,$4,$5,
                    clock_timestamp()+interval '10 minutes',$6,$7)",
        )
        .bind(claim.work_id)
        .bind(agent_id)
        .bind(user)
        .bind(NATIVE_TEXT_WORKER)
        .bind(lease)
        .bind(&decision)
        .bind(json!({"_agent_run_identity":identity}))
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"INSERT INTO public.work_attempts
                (id,work_id,attempt_number,phase,status,worker_id,lease_token,finished_at,data)
             VALUES($1,$2,1,'CREATE','SUCCESS',$3,$4,clock_timestamp(),'{"native_exec_forced":true}'),
                   ($5,$2,2,'DISPATCH','CLAIMED',$3,$6,NULL,$7)"#,
        )
        .bind(Uuid::new_v4())
        .bind(claim.work_id)
        .bind(NATIVE_TEXT_WORKER)
        .bind(Uuid::new_v4())
        .bind(claim.attempt_id)
        .bind(lease)
        .bind(json!({"native_exec_forced":true,"agent_run":identity}))
        .execute(&mut *tx)
        .await?;
        let active = authorize_work(&mut tx, &claim)
            .await
            .expect("exact forced high with standard fallback");
        assert_eq!(active.phase_inference_id, Some(inference_id));

        for invalid in [
            json!({"driver_code":"internal"}),
            json!({"decision_inference":{}}),
        ] {
            let mut forged = tx.begin().await?;
            sqlx::query("UPDATE public.work SET dispatch_result=dispatch_result||$2 WHERE id=$1")
                .bind(claim.work_id)
                .bind(invalid)
                .execute(&mut *forged)
                .await?;
            assert!(matches!(
                authorize_work(&mut forged, &claim).await,
                Err(InferenceError::Forbidden)
            ));
            forged.rollback().await?;
        }
        let mut forged = tx.begin().await?;
        sqlx::query("UPDATE public.work_attempts SET data=data-'native_exec_forced' WHERE id=$1")
            .bind(claim.attempt_id)
            .execute(&mut *forged)
            .await?;
        assert!(matches!(
            authorize_work(&mut forged, &claim).await,
            Err(InferenceError::Forbidden)
        ));
        forged.rollback().await?;
        sqlx::query("UPDATE public.work SET forced_effort='standard' WHERE id=$1")
            .bind(claim.work_id)
            .execute(&mut *tx)
            .await?;
        assert!(matches!(
            authorize_work(&mut tx, &claim).await,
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
            work_id: parent_id,
            attempt_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            lease_token: Uuid::new_v4(),
            inference_id: Uuid::new_v4(),
        };
        let mut proof = json!(evidence);
        proof["plan_step"] = json!(2);
        proof["parent_revision"] = json!(6);
        let mut link = ParentLink {
            delegation: None,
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
        later_leaf["plan_step"] = json!(MAX_PUBLISHED_LEAVES);
        let wrong_step = ParentLink {
            delegation: None,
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
            tracked_leaf: false,
            catalogue: None,
            selected_tools: json!([]),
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
                    "work_step":"planning",
                    "driver_code":"internal",
                    "work_id":evidence.work_id,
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
    fn work_binding_uses_the_admitted_run_driver_and_reasoning_effort() {
        let claim = WorkClaim {
            work_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            agent_id: 1,
            model_id: 2,
            model_code: "synthetic-claude".into(),
            reasoning_effort: Some("high".into()),
            executor_profile_effort: Some("standard".into()),
            request_limit: Some(5),
            driver: WorkDriver::ClaudeEmbedded,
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
    fn work_dispatch_is_bound_to_its_registered_tool_output_and_phase() {
        let claim = WorkClaim {
            work_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            agent_id: 1,
            model_id: 2,
            model_code: "synthetic-dispatcher".into(),
            reasoning_effort: None,
            executor_profile_effort: None,
            request_limit: Some(DISPATCH_REQUEST_LIMIT),
            driver: WorkDriver::Internal,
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
            prompt: "Choose the synthetic work route".into(),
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
        assert!(claim.permits_step(&request, WorkStep::Dispatch));
        assert!(!claim.permits(&request));
        let mut forged = spec;
        forged.mode = StructuredMode::Prompted;
        let correct_output =
            std::mem::replace(&mut request.output, Output::Registered { spec: forged });
        assert!(!claim.permits_step(&request, WorkStep::Dispatch));
        request.output = correct_output;
        request.history.push(PromptMessage {
            role: PromptRole::OutputRetryFeedback,
            content: "synthetic retry".into(),
        });
        assert!(!claim.permits_step(&request, WorkStep::Dispatch));

        let mut identity = json!({
            "work_step": "dispatch", "work_id": claim.work_id,
            "attempt_id": claim.attempt_id, "request_limit": DISPATCH_REQUEST_LIMIT,
        });
        assert!(step_matches_identity(&claim, &identity, WorkStep::Dispatch));
        assert!(!step_matches_identity(&claim, &identity, WorkStep::Execute));
        identity["attempt_id"] = json!(Uuid::new_v4());
        assert!(!step_matches_identity(
            &claim,
            &identity,
            WorkStep::Dispatch
        ));
    }
}
