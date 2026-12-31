//! Publish a root Work's text plan from its settled model receipt.
//!
//! The parked tree has no live lease. Scheduling a leaf is a separate Work
//! transition, with its own attempt and inherited execution scope.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, Postgres, Transaction};
use uuid::Uuid;

use super::{
    inference::{WorkClaim, WorkDriver, valid_chat_work_source_in},
    native_text::{LaunchError, WORKER},
};
use crate::app::{
    dispatch::plan::{PlanLimits, PlanStep},
    inference::contracts::{InferenceError, InferenceRequest, Output},
    inference::store::{InferenceState, InferenceStore, StoreError},
};

pub(super) mod activate;
pub(super) mod advance;
mod collection;
mod context;
pub(super) mod finish;
pub(super) mod planner_output_validation;
mod planner_prompt;
pub(crate) use planner_prompt::planner_evaluation_prompt;
pub(super) mod progress;
pub(super) mod reads;
pub(super) mod reserve;
pub(super) mod retry;
pub(super) mod synthesis;
mod synthesis_input;
mod validate;
pub(super) mod workflow;

const PURPOSE: &str = "agent.planning";
const HOLD: &str = "native_plan_review";
pub(super) const RECEIPT_VERSION: &str = "galaris.native-task-plan-publication/v1";
#[cfg(test)]
const REQUEST_LIMIT: u32 = 4;
const OUTPUT_RETRIES: u32 = 2;
pub(in crate::app::orchestration::work) const MAX_PLAN_LEAVES: usize = 250;
// The cursor, ordinal and final step count are bound as PostgreSQL integer.
pub(in crate::app::orchestration::work) const MAX_PUBLISHED_LEAVES: usize = i32::MAX as usize;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PlanningEvidence {
    pub work_id: Uuid,
    pub attempt_id: Uuid,
    pub run_id: Uuid,
    pub lease_token: Uuid,
    pub inference_id: Uuid,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    pub schema_version: String,
    pub evidence: PlanningEvidence,
    pub children: Vec<Uuid>,
    pub parent_revision: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inventory_items: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    series: Option<collection::series::Shape>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inventory_followups: Option<usize>,
    /// Explicit closing steps appended after the last allocated wave.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    early_reports: Option<usize>,
}

impl Receipt {
    pub(super) fn bounded(&self, limits: PlanLimits) -> bool {
        let reports = self.early_reports.unwrap_or_default();
        if self.early_reports == Some(0) || reports >= limits.max_leaves {
            return false;
        }
        if let Some(series) = self.series {
            return self.inventory_items.is_none()
                && self.inventory_followups.is_none()
                && series.valid(self.children.len(), limits, reports);
        }
        let Some(items) = self.inventory_items else {
            return self.inventory_followups.is_none()
                && (reports == 0 || self.children.len() == 1 + reports)
                && (1..=limits.max_leaves).contains(&self.children.len());
        };
        let Some(allocated) = self.children.len().checked_sub(1 + reports) else {
            return false;
        };
        let followups = self.inventory_followups.unwrap_or(0);
        let Some(total) = items.checked_add(followups) else {
            return false;
        };
        followups < limits.max_leaves
            && reports <= followups
            && allocated + reports <= total
            && (allocated == total
                || (allocated > 0 && limits.max_leaves > 0 && allocated % limits.max_leaves == 0))
    }

    fn complete(&self) -> bool {
        self.early_reports.is_none()
            && self
                .series
                .is_none_or(|shape| shape.complete(self.children.len()))
            && self.inventory_items.is_none_or(|items| {
                items
                    .checked_add(1)
                    .and_then(|n| n.checked_add(self.inventory_followups.unwrap_or(0)))
                    == Some(self.children.len())
            })
    }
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
                InferenceError::Unavailable("This Work's native planner is unavailable.")
            }
            Self::Journal(error) => {
                tracing::debug!(kind = ?std::mem::discriminant(&error), "Plan journal failure");
                InferenceError::Storage
            }
            Self::Database(_) | Self::Launch(LaunchError::Storage(_)) => {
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
    claim: WorkClaim,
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
         FROM public.work t JOIN public.work_attempts a ON a.work_id=t.id
         JOIN public.agents g ON g.id=t.agent_id AND g.deleted_at IS NULL
         WHERE t.id=$1 AND a.id=$2 AND a.lease_token=$3 AND t.lease_owner=$4
           AND a.worker_id=$4 AND t.status='PLAN' AND a.phase='PLAN'
           AND NOT t.cancel_requested AND t.deleted_at IS NULL AND t.data IS NOT NULL
           AND t.parent_id IS NULL AND t.goal_id IS NULL
           AND (t.source_work_id IS NULL OR (t.data->'_replacement'->>'state'='confirmed'
             AND EXISTS (SELECT FROM public.conversation_work_links replacement
               WHERE replacement.work_id=t.id AND starts_with(replacement.action_key,'replace:')
               AND t.data->'_replacement'->>'action_key'=replacement.action_key)))
           AND ((t.contact_memory_item_id IS NULL) OR a.data ? 'native_chat_work_link') AND t.requester_agent_id IS NULL
           AND t.requester_user_id IS NOT NULL AND t.execution_result IS NULL
           AND ((t.ai AND t.message_platform='openai' AND t.data ? 'native_openai')
                OR (t.messages IS NULL AND
                ((COALESCE(a.data ?| ARRAY['native_chat_work_link','native_chat_work_role_id'],false))
                OR (t.messenger_connection_id IS NULL AND t.messenger_message_id IS NULL
                    AND t.message_platform IS NULL AND t.message_group_id IS NULL
                    AND t.data->>'origin' IS DISTINCT FROM 'conversation'
                    AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=t.id)))))
           AND a.data IS NOT NULL
           AND ((NOT $5 AND a.attempt_number+
                    CASE WHEN a.data->'native_plan_recovery'=t.data->'blocked_recovery'
                       AND EXISTS (SELECT FROM public.work_attempts r WHERE r.work_id=t.id AND r.worker_id=$4
                          AND r.phase='PLAN' AND r.attempt_number=t.attempt_count AND r.finished_at IS NOT NULL
                          AND a.data#>'{native_plan_recovery,attempt_id}'=to_jsonb(r.id)) THEN 1 ELSE 0 END=t.attempt_count
                 AND NOT EXISTS (SELECT FROM public.work_attempts newer WHERE newer.work_id=t.id
                                 AND newer.attempt_number>t.attempt_count))
                OR ($5 AND a.status='SUCCESS' AND a.finished_at IS NOT NULL
                    AND jsonb_typeof(a.data->'native_plan_publication')='object'))
         FOR UPDATE OF t,a",
    )
    .bind(evidence.work_id)
    .bind(evidence.attempt_id)
    .bind(evidence.lease_token)
    .bind(WORKER)
    .bind(published)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(PlanPublishError::Forbidden)?;
    if (source.attempt_data.get("native_chat_work_link").is_some()
        || source
            .attempt_data
            .get("native_chat_work_role_id")
            .is_some())
        && !valid_chat_work_source_in(tx, evidence.work_id, evidence.attempt_id).await?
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
        || !receipt.bounded(limits)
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
    let (plan, cost) = match source.plan.as_ref() {
        Some(_) => {
            let parked = progress::verified_parked_in(store, tx, evidence).await?;
            return Ok(parked.publication.children);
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
            if !children(tx, evidence.work_id).await?.is_empty() {
                return Err(PlanPublishError::Conflict);
            }
            settled_plan(store, tx, evidence, &source, Some(expiry)).await?
        }
    };

    let total_cost = source.cost + cost;
    if !source.cost.is_finite() || source.cost < 0.0 || !total_cost.is_finite() {
        return Err(PlanPublishError::Unsupported);
    }
    let children = materialize_leaves(tx, &source, evidence.work_id, 0, &plan.leaves).await?;
    let receipt = Receipt {
        early_reports: None,
        inventory_items: None,
        series: collection::series::shape(&plan.plan)?,
        inventory_followups: None,
        schema_version: RECEIPT_VERSION.into(),
        evidence,
        children,
        parent_revision: source
            .revision
            .checked_add(1)
            .ok_or(PlanPublishError::Conflict)?,
    };
    let parked = sqlx::query(
        "UPDATE public.work SET plan=$3,cost=$4,paused=true,
               data=(data-'_agent_run_identity') || jsonb_build_object(
                   'pause_reasons',$5::jsonb,'result_contract',$6::jsonb),
               lease_token=NULL,lease_expires_at=NULL,next_attempt_at=NULL,
               updated_at=clock_timestamp(),revision=revision+1
         WHERE id=$1 AND lease_token=$2 AND lease_expires_at>clock_timestamp()
           AND NOT EXISTS (SELECT FROM public.work_attempts newer WHERE newer.work_id=$1
                           AND newer.attempt_number>work.attempt_count)",
    )
    .bind(evidence.work_id)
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
        "UPDATE public.work_attempts SET status='SUCCESS',finished_at=clock_timestamp(),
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
    super::control::publish(tx, evidence.work_id).await?;
    Ok(receipt.children)
}

/// Bind the inherited scope and catalogue digest once per wave. Generate
/// identities locally so the receipt follows plan order independently of
/// PostgreSQL's row order. All rows and the receipt commit together.
async fn materialize_leaves(
    tx: &mut Transaction<'_, Postgres>,
    source: &Source,
    root: Uuid,
    start: usize,
    leaves: &[PlanStep],
) -> Result<Vec<Uuid>, PlanPublishError> {
    if start.saturating_add(leaves.len()) > MAX_PUBLISHED_LEAVES {
        return Err(PlanPublishError::Conflict);
    }
    if leaves.is_empty() {
        return Ok(Vec::new());
    }
    let language = source.data["language"]
        .as_str()
        .filter(|language| matches!(*language, "en" | "fr" | "zh"))
        .ok_or(PlanPublishError::Unsupported)?;
    let mut common = json!({
        "pause_reasons":["plan"],
        "plan_depth":1,
        "language":language,
        "execution_scope":source.data["execution_scope"],
    });
    if source.data["objective_is_standalone"] == Value::Bool(true) {
        common["objective_is_standalone"] = Value::Bool(true);
    }
    if let Some(version) = reads::version(&source.attempt_data)? {
        common["tool_catalog_version"] = json!(version);
    }
    #[derive(Serialize)]
    struct Leaf<'a> {
        id: Uuid,
        label: &'a str,
        objective: &'a str,
        effort: &'static str,
        details: Value,
    }
    let mut rows = Vec::with_capacity(leaves.len());
    for (offset, leaf) in leaves.iter().enumerate() {
        let mut details = json!({"plan_step":start+offset, "organization":leaf.organization,
            "artifact_policy":leaf.artifact_policy,"delivery_policy":leaf.delivery_policy});
        if !leaf.target_refs.is_empty() {
            details["target_refs"] = json!(leaf.target_refs);
        }
        if !leaf.tools.is_empty() {
            details["plan_tools"] = json!(leaf.tools);
        }
        rows.push(Leaf {
            id: Uuid::new_v4(),
            label: &leaf.label,
            objective: &leaf.objective,
            effort: super::native_text::effort_code(leaf.effort),
            details,
        });
    }
    let inserted = sqlx::query(
        "INSERT INTO public.work
               (id,parent_id,label,objective,objective_media_type,status,paused,ai,cost,effort,
                agent_id,requester_user_id,created_by,updated_by,lease_owner,data,project_task_id,topic_id)
         SELECT leaf.id,$2,leaf.label,leaf.objective,'text/html','DISPATCH',true,false,0,leaf.effort,
                $3,$4,$4,$4,$5,$6::jsonb||leaf.details||jsonb_build_object('_original_demand',leaf.objective),
                root.project_task_id,root.topic_id
         FROM jsonb_to_recordset($1::jsonb) AS leaf(id uuid,label text,objective text,effort text,details jsonb)
         CROSS JOIN public.work root WHERE root.id=$2",
    )
    .bind(sqlx::types::Json(&rows))
    .bind(root)
    .bind(source.agent_id)
    .bind(source.requester)
    .bind(WORKER)
    .bind(common)
    .execute(&mut **tx)
    .await?;
    if inserted.rows_affected() != rows.len() as u64 {
        return Err(PlanPublishError::Conflict);
    }
    Ok(rows.into_iter().map(|leaf| leaf.id).collect())
}

async fn children(
    tx: &mut Transaction<'_, Postgres>,
    parent: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT id FROM public.work c WHERE parent_id=$1
           AND NOT COALESCE(NOT c.ai AND c.parent_id=c.source_work_id
               AND NOT c.data ? 'plan_step' AND c.data#>>'{awaiting_reply,kind}'='process',false)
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
        || claim.work_id != evidence.work_id
        || claim.attempt_id != evidence.attempt_id
        || claim.run_id != evidence.run_id
        || claim.driver != WorkDriver::Internal
        || claim.agent_id != source.agent_id
        || claim.request_limit.is_none_or(|n| n == 0)
        || authority.requester_user_id != Some(source.requester)
        || authority.source_kind.as_deref() != Some("work")
        || authority.source_id.as_deref() != Some(&evidence.work_id.to_string())
        || authority.manual_driver
        || authority.messenger_origin
        || frozen["agent_id"] != json!(source.agent_id)
        || frozen["api_request"]["request_limit"] != json!(claim.request_limit)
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
            if name == "final_result" && known_plan_schema(schema))
        || identity["schema_version"] != "galaris.agent-run-identity/v1"
        || identity["work_step"] != "planning"
        || identity["work_id"] != json!(claim.work_id)
        || identity["attempt_id"] != json!(claim.attempt_id)
        || identity["request_run_id"] != json!(claim.run_id)
        || identity["planning_inference_id"] != json!(evidence.inference_id)
        || identity["driver_code"] != json!(claim.driver)
        || identity["model_id"] != json!(claim.model_id)
        || identity["model_code"] != json!(claim.model_code)
        || identity["executor_profile_effort"] != json!(claim.executor_profile_effort)
        || identity["execution_scope"] != source.data["execution_scope"]
        || identity["reasoning_effort"] != json!(claim.reasoning_effort)
        || identity["request_limit"] != json!(claim.request_limit)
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
    let plan = validate::prepare_with_catalogue(
        result
            .structured_output
            .ok_or(PlanPublishError::Unsupported)?,
        evidence.work_id,
        &source.data["execution_scope"],
        frozen_plan_limits(identity)?,
        &reads::names(&source.attempt_data)?,
    )?;
    let mut plan = workflow::recovery::restore(store, tx, source, evidence, plan).await?;
    collection::restore(&mut plan, source, evidence.work_id)?;
    if let Some(version) = reads::version(&source.attempt_data)? {
        plan.plan["tool_catalog_version"] = json!(version);
    }
    Ok((plan, ledger.cost))
}

pub(in crate::app::orchestration::work) fn frozen_plan_limits(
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
        schema: plan_schema().clone(),
    }
}

/// A persisted attempt must still be executable with its original schema.
/// The earlier schema required a positive estimate, even for an empty batch.
pub(super) fn legacy_plan_schema() -> &'static Value {
    static LEGACY: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        let mut schema = plan_schema().clone();
        let step = &mut schema["$defs"]["PlanStep"];
        step["properties"]["item_count"]["anyOf"][0]["minimum"] = json!(1);
        step["required"] = json!([
            "objective",
            "label",
            "effort",
            "tools",
            "steps",
            "item_count",
            "item_work",
            "collection"
        ]);
        step["properties"]["item_count"]["description"] = json!(concat!(
            "Number of independently processable items covered by this step; null if unknown. ",
            "Count one for a coherent work, not its phases, chapters or implementation files. ",
            "Substantial per-item work or large/unknown batches require substeps or collection. ",
            "A mechanical batch of at most 5 known items may stay one leaf."
        ));
        schema
    });
    &LEGACY
}

pub(super) fn known_plan_schema(schema: &Value) -> bool {
    schema == plan_schema() || schema == legacy_plan_schema()
}

pub(super) fn plan_schema() -> &'static Value {
    static SCHEMA: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("native_plan/plan_schema.json"))
            .expect("checked-in Pydantic Plan schema must be JSON")
    });
    &SCHEMA
}

#[cfg(test)]
#[path = "../tests/work/native_plan/mod.rs"]
mod tests;
