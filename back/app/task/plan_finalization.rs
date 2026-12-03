//! Persist an ordinary root's successful PLAN result under its current claim.

use std::collections::BTreeSet;

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{plan_storage::LOCK_ATTEMPT, scheduler_outcome::clock, timing};

#[derive(Deserialize, Serialize)]
pub(super) struct CompletedLeaf {
    id: String,
    step: usize,
    revision: i32,
    cost: f64,
    evidence: Value,
}

impl CompletedLeaf {
    pub(super) fn is_step(&self, step: usize, id: &str) -> bool {
        self.step == step && self.id == id
    }
}

#[derive(Deserialize)]
pub(super) struct FinalizePlanSuccess {
    task: String,
    lease: String,
    revision: i32,
    objective: Option<String>,
    original_plan: Value,
    original_data: Value,
    base_cost: f64,
    cost: f64,
    child_cost: f64,
    feedback: Option<String>,
    result: Value,
    children: Vec<CompletedLeaf>,
    actor: Option<i32>,
}

fn clean_success(evidence: &Value) -> bool {
    let feedback = evidence["feedback"].as_str().map(str::trim).unwrap_or_default();
    let text = if feedback.is_empty() {
        evidence["result"].as_str().map(str::trim).unwrap_or_default()
    } else {
        feedback
    };
    evidence["success"] == true
        && evidence["skipped"] != true
        && evidence["recovered"] != true
        && evidence["objective_blocker"].as_str().is_none_or(|value| value.trim().is_empty())
        && !text.get(..8).is_some_and(|prefix| prefix.eq_ignore_ascii_case("BLOCKED:"))
}

pub(super) fn ordinary_leaf(step: &Value) -> bool {
    step.is_object()
        && step.get("collection").is_none_or(Value::is_null)
        && step.get("steps").is_none_or(|steps| steps.is_null() || steps.as_array().is_some_and(Vec::is_empty))
}

pub(super) fn collection_successor(step: &Value) -> bool {
    ordinary_leaf(step) && step["effort"] == "standard" && step["tools"] == json!([])
        && step["organization"] == "direct" && step["artifact_policy"] == "none"
        && step["delivery_policy"] == "forbidden" && step["label"].is_string()
        && step["objective"].is_string()
}

/// Private standalone placement. Wire/IPC requests always validate as Flat.
#[derive(Clone, Copy)]
pub(super) enum Placement<'a> {
    Flat,
    TaskRead,
    AfterRecovery { slot: usize, blocked: &'a str },
    InsideGroup(&'a str),
    Collection { root: &'a str, discovery: &'a str },
    AfterGroup { group: &'a str, plan: &'a Value },
    AfterCollection { group: &'a str, plan: &'a Value },
}

impl<'a> Placement<'a> {
    pub(super) fn parent(self) -> Option<&'a str> {
        match self { Self::InsideGroup(root) | Self::Collection { root, .. } => Some(root), _ => None }
    }

    fn completed_group(self) -> (Option<&'a str>, Option<String>) {
        match self {
            Self::AfterGroup { group, plan } | Self::AfterCollection { group, plan } => (Some(group), Some(plan.to_string())),
            _ => (None, None),
        }
    }

    pub(super) fn supports_steps(self, steps: &[Value]) -> bool {
        match self {
            Self::Flat | Self::InsideGroup(_) => steps.iter().all(ordinary_leaf),
            Self::TaskRead => matches!(steps, [step] if ordinary_leaf(step)
                && step["effort"] == "standard" && step["tools"] == json!(["task_get"])
                && step["organization"] == "direct" && step["artifact_policy"] == "none"
                && step["delivery_policy"] == "forbidden"),
            // The sealed splice keeps the blocker and inserts its alternative
            // immediately after it, even when there was no later step.
            Self::AfterRecovery { slot, .. } => steps.len() >= slot + 2 && steps.iter().all(collection_successor),
            Self::Collection { .. } => steps.split_first().is_some_and(|(discovery, items)|
                ordinary_leaf(discovery) && discovery.get("collection_key").is_none()
                    && !items.is_empty() && items.iter().all(|step|
                        ordinary_leaf(step) && step["collection_key"].is_string() && step["tools"] == json!([]))),
            Self::AfterGroup { plan, .. } => steps.split_first().is_some_and(|(first, suffix)| {
                first.get("collection").is_none_or(Value::is_null)
                    && first["steps"].as_array().is_some_and(|nested| !nested.is_empty() && nested.iter().all(ordinary_leaf)
                        && first["steps"] == plan["steps"] && plan["cursor"].as_u64() == Some(nested.len() as u64))
                    && !suffix.is_empty() && suffix.iter().all(ordinary_leaf)
            }),
            Self::AfterCollection { plan, .. } => steps.split_first().is_some_and(|(first, rest)|
                plan.get("collection").is_some_and(Value::is_object)
                    && first["collection"] == plan["collection"] && exhausted_collection(plan)
                    && (rest.is_empty() || matches!(rest, [tail] if collection_successor(tail)))),
        }
    }

    pub(super) fn discovery(self) -> Option<&'a str> {
        match self { Self::Collection { discovery, .. } => Some(discovery), _ => None }
    }

    pub(super) fn recovered(self) -> Option<&'a str> {
        self.recovery().map(|(_, blocked)| blocked)
    }

    fn recovery(self) -> Option<(usize, &'a str)> {
        match self { Self::AfterRecovery { slot, blocked } => Some((slot, blocked)), _ => None }
    }

    pub(super) fn completed_collection(self) -> Option<&'a str> {
        match self { Self::AfterCollection { group, .. } => Some(group), _ => None }
    }
}

pub(super) fn exhausted_collection(plan: &Value) -> bool {
    let Some(steps) = plan["steps"].as_array() else { return false };
    let Some(items) = plan["inventory"]["items"].as_array() else { return false };
    plan["collection"].is_object()
        && plan["inventory"]["schema_version"] == "galaris.collection/v1"
        && plan["inventory"]["complete"] == true
        && (if items.is_empty() {
            plan["_native_empty_collection"] == true
                && matches!(steps.as_slice(), [discovery]
                    if ordinary_leaf(discovery) && discovery.get("collection_key").is_none())
        } else {
            items.len() <= crate::plan_collection::MAX_INVENTORY_ITEMS
        })
        && plan["inventory"]["item_count"].as_u64() == Some(items.len() as u64)
        && steps.len() == items.len() + 1 && plan["cursor"].as_u64() == Some(steps.len() as u64)
        && steps[1..].iter().zip(items).all(|(step, item)| step["collection_key"].is_string()
            && step["collection_key"] == item["key"] && ordinary_leaf(step))
}

pub(super) fn valid_completed_leaves(
    leaves: &[CompletedLeaf], size: usize, root: &str, successor: Option<&str>, placement: Placement<'_>,
) -> bool {
    let mut ids = BTreeSet::new();
    let mut slots = BTreeSet::new();
    leaves.len() == size
        && (!matches!(placement, Placement::TaskRead) || size == 1)
        && placement.recovery().is_none_or(|(slot, blocked)| leaves.iter().any(|child| child.is_step(slot, blocked)))
        && leaves.iter().all(|child| {
        let valid_result = if let Some((slot, id)) = placement.recovery().filter(|(_, id)| *id == child.id) {
            child.is_step(slot, id) && child.evidence["success"] == true && child.evidence["recovered"] == true
                && child.evidence["skipped"] != true && child.evidence["tools_used"] == json!([])
                && child.evidence["result"].as_str().is_some_and(|text|
                    text.trim_start().get(..8).is_some_and(|prefix| prefix.eq_ignore_ascii_case("BLOCKED:")))
        } else { clean_success(&child.evidence) };
        child.id != root && successor != Some(child.id.as_str()) && ids.insert(child.id.as_str())
            && child.step < size && slots.insert(child.step) && child.revision > 0
            && child.cost.is_finite() && child.cost >= 0.0 && valid_result
            && (!matches!(placement, Placement::TaskRead) || child.evidence["tools_used"] == json!(["task_get"]))
    })
}

impl FinalizePlanSuccess {
    pub(super) fn validate(&self) -> bool {
        self.validate_at(Placement::Flat)
    }

    fn validate_at(&self, placement: Placement<'_>) -> bool {
        let Some(plan) = self.original_plan.as_object() else { return false };
        let Some(steps) = plan.get("steps").and_then(Value::as_array) else { return false };
        let size = self.children.len();
        self.revision > 0
            && (if let Some(discovery) = placement.discovery() {
                exhausted_collection(&self.original_plan)
                    && self.children.iter().any(|child| child.is_step(0, discovery))
            } else { (1..=250).contains(&size) && plan.get("collection").is_none_or(Value::is_null) })
            && steps.len() == size
            && plan.get("cursor").and_then(Value::as_u64) == Some(size as u64)
            && plan.get("failure_task_id").is_none_or(Value::is_null)
            // A sealed empty collection has only its already-completed discovery.
            // This exception is for finalization, not for launching a leaf.
            && (placement.supports_steps(steps)
                || (placement.discovery().is_some() && self.original_plan["_native_empty_collection"] == true
                    && matches!(steps.as_slice(), [discovery]
                        if ordinary_leaf(discovery) && discovery.get("collection_key").is_none())))
            && (self.original_data.is_object() || self.original_data.is_null())
            && self.original_data.get("pause_reasons")
                .is_none_or(|pauses| pauses.is_null() || pauses.as_array().is_some_and(Vec::is_empty))
            && self.base_cost.is_finite() && self.base_cost >= 0.0
            && self.cost.is_finite() && self.cost >= self.base_cost
            && self.child_cost.is_finite() && self.child_cost >= 0.0
            && self.result["success"] == true
            && self.result["disposition"] == "completed"
            && self.result["prompt"].as_str() == Some(self.objective.as_deref().unwrap_or_default())
            && self.result["result"].is_string()
            && self.result["cost"].as_f64().is_some_and(|cost| cost.is_finite() && cost >= self.child_cost)
            && valid_completed_leaves(&self.children, size, &self.task, None, placement)
            && self.result["metadata"]["child_task_ids"]
                == json!(self.children.iter().map(|child| &child.id).collect::<Vec<_>>())
    }

    fn projected(&self) -> (Value, Value) {
        let mut plan = self.original_plan.clone();
        plan["accounted_child_cost"] = json!(self.child_cost);
        let mut data = self.original_data.as_object().cloned().unwrap_or_default();
        data.remove("objective_blocker");
        data.remove("pause_reasons");
        (plan, if data.is_empty() { Value::Null } else { Value::Object(data) })
    }
}

const LOCK_ROOT: &str = "
    SELECT t.status::text AS phase, t.agent_id, t.revision, t.lifecycle_timing,
        t.plan IS NOT DISTINCT FROM $4::text::jsonb
            AND coalesce(t.data, 'null'::jsonb) = $5::text::jsonb AND t.cost = $6 AS source_matches
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.parent_id IS NOT DISTINCT FROM $7::text::uuid AND t.lease_token = $2::text::uuid
      AND t.lease_expires_at > clock_timestamp() AND t.objective IS NOT DISTINCT FROM $3::text
      AND t.status IN ('PLAN', 'SUCCESS') AND NOT t.paused AND NOT t.cancel_requested AND t.deleted_at IS NULL
    FOR UPDATE";

// The stronger root lock excludes a concurrent child FK insertion. Existing
// children lock in identity order and must match all of the observed manifest.
const LOCK_CHILDREN: &str = "
    SELECT s.id IS NOT NULL
      AND t.agent_id IS NOT DISTINCT FROM $3::integer
      AND t.status = 'SUCCESS' AND t.lease_token IS NULL AND NOT t.cancel_requested
      AND (CASE WHEN t.id=$5::text::uuid THEN t.plan=$6::text::jsonb
                ELSE coalesce(t.plan, 'null'::jsonb) IN ('null'::jsonb, '{}'::jsonb) END)
      AND t.revision = s.revision AND t.data->'plan_step' = to_jsonb(s.step)
      AND t.cost = s.cost
      AND jsonb_build_object('label',t.label, 'feedback',t.feedback, 'result',t.execution_result->'result',
            'success',t.execution_result->'success', 'tools_used',t.execution_result->'tools_used',
            'objective_blocker',t.data->'objective_blocker', 'skipped',t.data->'plan_skipped',
            'recovered',t.data->'plan_blocked_recovered') = s.evidence
    FROM public.tasks t
    LEFT JOIN jsonb_to_recordset($2::text::jsonb) AS s (id uuid, step integer, revision integer,
        cost double precision, evidence jsonb) ON t.id = s.id
    WHERE t.parent_id = $1::text::uuid AND t.deleted_at IS NULL
      AND ($4::integer IS NULL OR jsonb_typeof(t.data->'plan_step') IS DISTINCT FROM 'number'
            OR t.data->'plan_step' < to_jsonb($4::integer))
    ORDER BY t.id LIMIT $7::integer FOR NO KEY UPDATE OF t";

pub(super) async fn completed_leaves_match(
    tx: &mut Transaction<'_, Postgres>, root: &str, leaves: &[CompletedLeaf],
    agent: Option<i32>, before: Option<i32>, placement: Placement<'_>,
) -> Result<bool, Error> {
    let manifest = serde_json::to_string(leaves).expect("validated terminal manifest");
    let (group, plan) = placement.completed_group();
    let limit = if placement.discovery().is_some() {
        crate::plan_collection::MAX_INVENTORY_ITEMS as i32 + 2
    } else { 251 };
    let exact = query_scalar::<_, Option<bool>>(LOCK_CHILDREN)
        .bind(root).bind(manifest).bind(agent).bind(before).bind(group).bind(plan).bind(limit)
        .fetch_all(&mut **tx).await?;
    Ok(exact.len() == leaves.len() && exact.iter().all(|matched| *matched == Some(true)))
}

const FINALIZE: &str = "
    UPDATE public.tasks t
    SET status = 'SUCCESS', plan = $4::text::jsonb, data = $5::text::jsonb,
        cost = $6, feedback = $7, execution_result = $8::text::jsonb,
        lifecycle_timing = coalesce($9::text::jsonb, t.lifecycle_timing),
        revision = t.revision + 1, updated_at = clock_timestamp(), updated_by = coalesce($10, t.updated_by)
    WHERE t.id = $1::text::uuid AND t.lease_token = $2::text::uuid AND t.revision = $3
      AND t.status = 'PLAN' AND t.lease_expires_at > clock_timestamp()
    RETURNING t.revision";

// PostgreSQL compares JSONB numbers by value. Raw JSON can spell the same
// number as a decimal or an exponent, so lexical equality is not a CAS proof.
const TERMINAL_MATCH: &str = "
    SELECT t.lease_expires_at > clock_timestamp()
       AND t.plan IS NOT DISTINCT FROM $2::text::jsonb AND t.data IS NOT DISTINCT FROM $3::text::jsonb
       AND t.cost = $4 AND t.feedback IS NOT DISTINCT FROM $5::text
       AND t.execution_result IS NOT DISTINCT FROM $6::text::jsonb
    FROM public.tasks t WHERE t.id = $1::text::uuid";

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    request: FinalizePlanSuccess,
) -> Result<Value, Error> {
    apply_at(tx, request, Placement::Flat).await
}

pub(super) async fn apply_standalone_group(
    tx: &mut Transaction<'_, Postgres>, request: Value, placement: Placement<'_>,
) -> Result<Value, Error> {
    let request: FinalizePlanSuccess = serde_json::from_value(request)
        .map_err(|_| Error::Protocol("invalid grouped PLAN finalization".into()))?;
    if !request.validate_at(placement) {
        return Err(Error::Protocol("invalid grouped PLAN finalization placement".into()));
    }
    apply_at(tx, request, placement).await
}

async fn apply_at(
    tx: &mut Transaction<'_, Postgres>, request: FinalizePlanSuccess, placement: Placement<'_>,
) -> Result<Value, Error> {
    let stale = || json!({"state": "stale"});
    let Some(root) = query(LOCK_ROOT).bind(&request.task).bind(&request.lease).bind(&request.objective)
        .bind(request.original_plan.to_string()).bind(request.original_data.to_string()).bind(request.base_cost)
        .bind(placement.parent())
        .fetch_optional(&mut **tx).await?
    else { return Ok(stale()) };
    let phase: String = root.try_get("phase")?;
    let revision: i32 = root.try_get("revision")?;
    let (plan, data) = request.projected();
    let plan = plan.to_string();
    let data = data.to_string();
    let result = request.result.to_string();
    if phase == "PLAN" {
        if revision != request.revision || !root.try_get::<bool, _>("source_matches")? {
            return Ok(stale());
        }
        if !completed_leaves_match(tx, &request.task, &request.children, root.try_get("agent_id")?, None, placement).await? {
            return Ok(stale());
        }
    } else if request.revision.checked_add(1) != Some(revision) {
        return Ok(stale());
    }
    if query_scalar::<_, i32>(LOCK_ATTEMPT).bind(&request.task).bind(&request.lease)
        .fetch_optional(&mut **tx).await?.is_none()
    {
        return Ok(stale());
    }
    if phase == "SUCCESS" {
        let matches = query_scalar::<_, bool>(TERMINAL_MATCH)
            .bind(&request.task).bind(plan).bind(data).bind(request.cost).bind(&request.feedback).bind(result)
            .fetch_one(&mut **tx).await?;
        return Ok(if matches { json!({"state": "replayed"}) } else { stale() });
    }
    let timing = timing::transition(
        root.try_get("lifecycle_timing")?, "SUCCESS", true, false, false, None, clock(tx).await?,
    ).map(|value| value.to_string());
    let committed = query_scalar::<_, i32>(FINALIZE)
        .bind(&request.task).bind(&request.lease).bind(revision).bind(plan).bind(data)
        .bind(request.cost).bind(&request.feedback).bind(result).bind(timing)
        .bind(request.actor.filter(|actor| *actor != 0)).fetch_optional(&mut **tx).await?;
    Ok(if committed.is_some() { json!({"state": "installed"}) } else { stale() })
}
