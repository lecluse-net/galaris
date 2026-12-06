//! Publish a root Task's text plan from its settled model receipt.
//!
//! The parked tree has no live lease. Scheduling a leaf is a separate Task
//! transition, with its own attempt and inherited execution scope.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, Postgres, Transaction};
use uuid::Uuid;

use super::{
    inference::{TaskClaim, TaskDriver, valid_chat_task_source_in},
    native_text::{LaunchError, WORKER},
};
use crate::app::{
    agent::{
        contracts::{InferenceError, InferenceRequest, Output},
        policy::plan::{PlanLimits, PlanStep},
    },
    llm::store::{InferenceState, InferenceStore, StoreError},
};

pub(super) mod activate;
pub(super) mod advance;
mod context;
pub(super) mod finish;
pub(super) mod planner_output_validation;
mod planner_prompt;
pub(super) mod progress;
pub(super) mod reserve;
pub(super) mod synthesis;
mod synthesis_input;
mod validate;
pub(super) mod workflow;

const PURPOSE: &str = "agent.planning";
const HOLD: &str = "native_plan_review";
pub(super) const RECEIPT_VERSION: &str = "galaris.native-task-plan-publication/v1";
const REQUEST_LIMIT: u32 = 4;
const OUTPUT_RETRIES: u32 = 2;
pub(in crate::app::task) const MAX_PLAN_LEAVES: usize = 250;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PlanningEvidence {
    pub task_id: Uuid,
    pub attempt_id: Uuid,
    pub run_id: Uuid,
    pub lease_token: Uuid,
    pub inference_id: Uuid,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    pub schema_version: String,
    pub evidence: PlanningEvidence,
    pub children: Vec<Uuid>,
    pub parent_revision: i32,
}

#[derive(Debug)]
pub(super) enum PlanPublishError {
    Forbidden,
    Conflict,
    Unsupported,
    Database(sqlx::Error),
    Journal(StoreError),
    Launch(LaunchError),
}

impl PlanPublishError {
    pub(super) fn inference_error(self) -> InferenceError {
        match self {
            Self::Launch(LaunchError::Inference(error)) => error,
            Self::Forbidden
            | Self::Conflict
            | Self::Launch(
                LaunchError::Forbidden | LaunchError::Conflict | LaunchError::NotFound,
            ) => InferenceError::Forbidden,
            Self::Unsupported
            | Self::Launch(LaunchError::Unsupported | LaunchError::InvalidInput) => {
                InferenceError::Unavailable("This Task's native planner is unavailable.")
            }
            Self::Database(_) | Self::Journal(_) | Self::Launch(LaunchError::Storage(_)) => {
                InferenceError::Storage
            }
        }
    }
}

impl From<sqlx::Error> for PlanPublishError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl From<StoreError> for PlanPublishError {
    fn from(error: StoreError) -> Self {
        Self::Journal(error)
    }
}

impl From<LaunchError> for PlanPublishError {
    fn from(error: LaunchError) -> Self {
        Self::Launch(error)
    }
}

impl From<InferenceError> for PlanPublishError {
    fn from(error: InferenceError) -> Self {
        match error {
            InferenceError::Forbidden => Self::Forbidden,
            error => Self::Launch(LaunchError::from(error)),
        }
    }
}

struct PreparedPlan {
    plan: Value,
    leaves: Vec<PlanStep>,
}

#[derive(FromRow)]
struct Source {
    agent_id: i32,
    owner: i32,
    requester: i32,
    revision: i32,
    cost: f64,
    data: Value,
    plan: Option<Value>,
    paused: bool,
    lease_token: Option<Uuid>,
    lease_expires_at: Option<DateTime<Utc>>,
    attempt_status: String,
    finished_at: Option<DateTime<Utc>>,
    attempt_data: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FrozenProof {
    inference_id: Uuid,
    lease_token: Uuid,
    claim: TaskClaim,
    step: String,
}

/// Return the durable child identities on the initial publication and on replay.
/// A savepoint rolls back the entire tree if the lease expires or a write fails.
pub(super) async fn publish_in(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    evidence: PlanningEvidence,
) -> Result<Vec<Uuid>, PlanPublishError> {
    let mut savepoint = transaction.begin().await?;
    let result = publish_locked(store, &mut savepoint, evidence).await;
    if result.is_ok() {
        savepoint.commit().await?;
    } else {
        savepoint.rollback().await?;
    }
    result
}

async fn lock_source(
    tx: &mut Transaction<'_, Postgres>,
    evidence: PlanningEvidence,
) -> Result<Source, PlanPublishError> {
    lock_plan_source(tx, evidence, false).await
}

/// Read the original archived planning attempt after locking an exact active
/// synthesis lease. It may now have a newer synthesis attempt.
async fn lock_published_source_in(
    tx: &mut Transaction<'_, Postgres>,
    evidence: PlanningEvidence,
) -> Result<Source, PlanPublishError> {
    lock_plan_source(tx, evidence, true).await
}

async fn lock_plan_source(
    tx: &mut Transaction<'_, Postgres>,
    evidence: PlanningEvidence,
    published: bool,
) -> Result<Source, PlanPublishError> {
    let source = sqlx::query_as::<_, Source>(
        "SELECT t.agent_id,g.user_id AS owner,t.requester_user_id AS requester,t.revision,
                t.cost,t.data,t.plan,t.paused,
                t.lease_token,t.lease_expires_at,a.status AS attempt_status,a.finished_at,
                a.data AS attempt_data
         FROM public.tasks t JOIN public.task_attempts a ON a.task_id=t.id
         JOIN public.agents g ON g.id=t.agent_id AND g.deleted_at IS NULL
         WHERE t.id=$1 AND a.id=$2 AND a.lease_token=$3 AND t.lease_owner=$4
           AND a.worker_id=$4 AND t.status='PLAN' AND a.phase='PLAN'
           AND NOT t.cancel_requested AND t.deleted_at IS NULL AND t.data IS NOT NULL
           AND t.parent_id IS NULL AND t.source_task_id IS NULL AND t.goal_id IS NULL
           AND t.topic_id IS NULL AND t.requester_agent_id IS NULL
           AND t.requester_user_id IS NOT NULL AND t.execution_result IS NULL
           AND ((COALESCE(a.data ?| ARRAY['native_chat_task_link','native_chat_task_role_id'],false))
                OR (t.messenger_connection_id IS NULL AND t.messenger_message_id IS NULL
                    AND t.message_platform IS NULL AND t.message_group_id IS NULL
                    AND t.data->>'origin' IS DISTINCT FROM 'conversation'
                    AND NOT EXISTS (SELECT FROM public.conversation_task_links l WHERE l.task_id=t.id)))
           AND t.contact_memory_item_id IS NULL AND t.messages IS NULL
           AND a.data IS NOT NULL
           AND ((NOT $5 AND a.attempt_number=t.attempt_count
                 AND NOT EXISTS (SELECT FROM public.task_attempts newer WHERE newer.task_id=t.id
                                 AND newer.attempt_number>a.attempt_number))
                OR ($5 AND a.status='SUCCESS' AND a.finished_at IS NOT NULL
                    AND jsonb_typeof(a.data->'native_plan_publication')='object'))
         FOR UPDATE OF t,a",
    )
    .bind(evidence.task_id)
    .bind(evidence.attempt_id)
    .bind(evidence.lease_token)
    .bind(WORKER)
    .bind(published)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(PlanPublishError::Forbidden)?;
    if (source.attempt_data.get("native_chat_task_link").is_some()
        || source
            .attempt_data
            .get("native_chat_task_role_id")
            .is_some())
        && !valid_chat_task_source_in(tx, evidence.task_id, evidence.attempt_id).await?
    {
        return Err(PlanPublishError::Forbidden);
    }
    Ok(source)
}

fn parked_receipt(
    source: &Source,
    evidence: PlanningEvidence,
) -> Result<Receipt, PlanPublishError> {
    let receipt = Receipt::deserialize(&source.attempt_data["native_plan_publication"])
        .map_err(|_| PlanPublishError::Conflict)?;
    let limits = frozen_plan_limits(&source.attempt_data["agent_run"])?;
    let cursor = progress::cursor(source.plan.as_ref().ok_or(PlanPublishError::Conflict)?)?;
    if source.attempt_status != "SUCCESS"
        || source.finished_at.is_none()
        || source.lease_token.is_some()
        || source.lease_expires_at.is_some()
        || !source.paused
        || source.data["pause_reasons"] != json!([HOLD])
        || receipt.schema_version != RECEIPT_VERSION
        || receipt.evidence != evidence
        || !(1..=limits.max_leaves).contains(&receipt.children.len())
        || progress::revision(receipt.parent_revision, cursor)? != source.revision
        || (cursor > 0
            && !progress::matches_current(
                &source.attempt_data["native_plan_progress"],
                evidence,
                &receipt.children,
                cursor,
            ))
        || (cursor == 0 && !source.attempt_data["native_plan_progress"].is_null())
    {
        return Err(PlanPublishError::Conflict);
    }
    Ok(receipt)
}

async fn publish_locked(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    evidence: PlanningEvidence,
) -> Result<Vec<Uuid>, PlanPublishError> {
    let source = lock_source(tx, evidence).await?;
    let identity = &source.attempt_data["agent_run"];
    let scope = &source.data["execution_scope"];
    let (plan, cost) = match source.plan.as_ref() {
        Some(plan) => {
            let receipt = parked_receipt(&source, evidence)?;
            let (mut prepared, _) = settled_plan(store, tx, evidence, &source, None).await?;
            prepared.plan["cursor"] = plan["cursor"].clone();
            if *plan != prepared.plan || children(tx, evidence.task_id).await? != receipt.children {
                return Err(PlanPublishError::Conflict);
            }
            if plan["cursor"] != 0 {
                progress::verify_completed_in(
                    store,
                    tx,
                    &source,
                    &receipt,
                    &prepared.leaves,
                    progress::cursor(plan)?,
                )
                .await?;
            }
            return Ok(receipt.children);
        }
        None => {
            let expiry = source.lease_expires_at.ok_or(PlanPublishError::Forbidden)?;
            if source.paused
                || source.attempt_status != "CLAIMED"
                || source.finished_at.is_some()
                || source.lease_token != Some(evidence.lease_token)
                || source.data["_agent_run_identity"] != *identity
                || !source.attempt_data["native_plan_publication"].is_null()
                || !sqlx::query_scalar::<_, bool>("SELECT clock_timestamp() < $1")
                    .bind(expiry)
                    .fetch_one(&mut **tx)
                    .await?
            {
                return Err(PlanPublishError::Forbidden);
            }
            if !children(tx, evidence.task_id).await?.is_empty() {
                return Err(PlanPublishError::Conflict);
            }
            settled_plan(store, tx, evidence, &source, Some(expiry)).await?
        }
    };

    let total_cost = source.cost + cost;
    if !source.cost.is_finite() || source.cost < 0.0 || !total_cost.is_finite() {
        return Err(PlanPublishError::Unsupported);
    }
    let language = source.data["language"]
        .as_str()
        .filter(|language| matches!(*language, "en" | "fr" | "zh"))
        .ok_or(PlanPublishError::Unsupported)?;
    let mut children = Vec::with_capacity(plan.leaves.len());
    for (index, leaf) in plan.leaves.into_iter().enumerate() {
        let id = Uuid::new_v4();
        let mut data = json!({
            "pause_reasons":["plan"],
            "plan_depth":1,
            "plan_step":index,
            "language":language,
            "organization":"direct",
            "artifact_policy":"none",
            "delivery_policy":"forbidden",
            "_original_demand":leaf.objective,
            "execution_scope":scope,
        });
        if source.data["objective_is_standalone"] == Value::Bool(true) {
            data["objective_is_standalone"] = Value::Bool(true);
        }
        sqlx::query(
            "INSERT INTO public.tasks
               (id,parent_id,label,objective,objective_media_type,status,paused,ai,cost,effort,
                agent_id,requester_user_id,created_by,updated_by,lease_owner,data)
             VALUES ($1,$2,$3,$4,'text/html','DISPATCH',true,false,0,'standard',
                     $5,$6,$6,$6,$7,$8)",
        )
        .bind(id)
        .bind(evidence.task_id)
        .bind(leaf.label)
        .bind(leaf.objective)
        .bind(source.agent_id)
        .bind(source.requester)
        .bind(WORKER)
        .bind(data)
        .execute(&mut **tx)
        .await?;
        children.push(id);
    }
    let receipt = Receipt {
        schema_version: RECEIPT_VERSION.into(),
        evidence,
        children,
        parent_revision: source
            .revision
            .checked_add(1)
            .ok_or(PlanPublishError::Conflict)?,
    };
    let parked = sqlx::query(
        "UPDATE public.tasks SET plan=$3,cost=$4,paused=true,
               data=(data-'_agent_run_identity') || jsonb_build_object(
                   'pause_reasons',$5::jsonb,'result_contract',$6::jsonb),
               lease_token=NULL,lease_expires_at=NULL,next_attempt_at=NULL,
               updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND lease_token=$2 AND lease_expires_at>clock_timestamp()
           AND NOT EXISTS (SELECT FROM public.task_attempts newer WHERE newer.task_id=$1
                           AND newer.attempt_number>tasks.attempt_count)",
    )
    .bind(evidence.task_id)
    .bind(evidence.lease_token)
    .bind(plan.plan)
    .bind(total_cost)
    .bind(json!([HOLD]))
    .bind(text_result_contract())
    .execute(&mut **tx)
    .await?;
    if parked.rows_affected() != 1 {
        return Err(PlanPublishError::Forbidden);
    }
    let closed = sqlx::query(
        "UPDATE public.task_attempts SET status='SUCCESS',finished_at=clock_timestamp(),
               cost=$2,error=NULL,retryable=false,
               data=data || jsonb_build_object('native_plan_publication',$3::jsonb)
         WHERE id=$1 AND status='CLAIMED' AND finished_at IS NULL",
    )
    .bind(evidence.attempt_id)
    .bind(cost)
    .bind(sqlx::types::Json(&receipt))
    .execute(&mut **tx)
    .await?;
    if closed.rows_affected() != 1 {
        return Err(PlanPublishError::Conflict);
    }
    Ok(receipt.children)
}

async fn children(
    tx: &mut Transaction<'_, Postgres>,
    parent: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT id FROM public.tasks WHERE parent_id=$1
         ORDER BY data->'plan_step' NULLS LAST,id FOR UPDATE",
    )
    .bind(parent)
    .fetch_all(&mut **tx)
    .await
}

async fn settled_plan(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    evidence: PlanningEvidence,
    source: &Source,
    expiry: Option<DateTime<Utc>>,
) -> Result<(PreparedPlan, f64), PlanPublishError> {
    let (frozen, authority, state, result) = match expiry {
        Some(expiry) => {
            store
                .terminal_before_in(tx, evidence.inference_id, expiry)
                .await?
        }
        None => store.terminal_in(tx, evidence.inference_id).await?,
    }
    .ok_or(PlanPublishError::Conflict)?;
    let proof = FrozenProof::deserialize(authority.origin_claim.as_ref().unwrap_or(&Value::Null))
        .map_err(|_| PlanPublishError::Forbidden)?;
    let request =
        InferenceRequest::deserialize(&frozen).map_err(|_| PlanPublishError::Forbidden)?;
    let identity = &source.attempt_data["agent_run"];
    let claim = proof.claim;
    if proof.step != "planning"
        || proof.inference_id != evidence.inference_id
        || proof.lease_token != evidence.lease_token
        || claim.task_id != evidence.task_id
        || claim.attempt_id != evidence.attempt_id
        || claim.run_id != evidence.run_id
        || claim.driver != TaskDriver::Internal
        || claim.agent_id != source.agent_id
        || claim.request_limit != Some(REQUEST_LIMIT)
        || authority.requester_user_id != Some(source.requester)
        || authority.source_kind.as_deref() != Some("task")
        || authority.source_id.as_deref() != Some(&evidence.task_id.to_string())
        || authority.manual_driver
        || authority.messenger_origin
        || frozen["agent_id"] != json!(source.agent_id)
        || frozen["api_request"]["request_limit"] != json!(REQUEST_LIMIT)
        || frozen["api_request"]["output_retries"] != json!(OUTPUT_RETRIES)
        || request.origin != claim.origin()
        || request.run_id != claim.run_id
        || request.llm_id != claim.model_id
        || request.purpose != PURPOSE
        || request.parameters.temperature != Some(0.0)
        || request
            .parameters
            .additional
            .get("reasoning_effort")
            .unwrap_or(&Value::Null)
            != &json!(claim.reasoning_effort)
        || !matches!(&request.output, Output::ToolJson { name, schema }
            if name == "final_result" && *schema == plan_schema())
        || identity["schema_version"] != "galaris.agent-run-identity/v1"
        || identity["task_step"] != "planning"
        || identity["task_id"] != json!(claim.task_id)
        || identity["attempt_id"] != json!(claim.attempt_id)
        || identity["request_run_id"] != json!(claim.run_id)
        || identity["planning_inference_id"] != json!(evidence.inference_id)
        || identity["driver_code"] != json!(claim.driver)
        || identity["model_id"] != json!(claim.model_id)
        || identity["model_code"] != json!(claim.model_code)
        || identity["executor_profile_effort"] != json!(claim.executor_profile_effort)
        || identity["execution_scope"] != source.data["execution_scope"]
        || identity["reasoning_effort"] != json!(claim.reasoning_effort)
        || identity["request_limit"] != json!(REQUEST_LIMIT)
        || identity["planning_result_contract"] != text_result_contract()
    {
        return Err(PlanPublishError::Forbidden);
    }
    if state != InferenceState::Completed || !result.success {
        return Err(PlanPublishError::Conflict);
    }
    // Corrections have their own physical receipts. The last AIResult only
    // carries the final call's usage, so use the whole durable charge.
    let ledger = store.read_in(tx, evidence.inference_id).await?;
    if ledger.status != InferenceState::Completed
        || ledger.attempts.len() != 1
        || !ledger.cost.is_finite()
        || ledger.cost < 0.0
    {
        return Err(PlanPublishError::Conflict);
    }
    let plan = validate::prepare_plan(
        result
            .structured_output
            .ok_or(PlanPublishError::Unsupported)?,
        evidence.task_id,
        &source.data["execution_scope"],
        frozen_plan_limits(identity)?,
    )?;
    Ok((plan, ledger.cost))
}

pub(in crate::app::task) fn frozen_plan_limits(
    identity: &Value,
) -> Result<PlanLimits, PlanPublishError> {
    let limits = &identity["planning_limits"];
    let max_depth = limits["max_depth"]
        .as_u64()
        .filter(|n| (1..=10).contains(n));
    let max_leaves = limits["max_leaves"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| (1..=MAX_PLAN_LEAVES).contains(n));
    let (Some(max_depth), Some(max_leaves)) = (max_depth, max_leaves) else {
        return Err(PlanPublishError::Unsupported);
    };
    Ok(PlanLimits {
        max_depth: max_depth as usize,
        max_leaves,
        parent_depth: 0,
    })
}

fn text_result_contract() -> Value {
    json!({"version":2,"requires_document":false,"requires_file":false,"requires_delivery":false})
}

pub(super) fn planning_output() -> Output {
    Output::ToolJson {
        name: "final_result".into(),
        schema: plan_schema(),
    }
}

pub(super) fn plan_schema() -> Value {
    serde_json::from_str(include_str!("native_plan/plan_schema.json"))
        .expect("checked-in Pydantic Plan schema must be JSON")
}

#[cfg(test)]
mod tests;
