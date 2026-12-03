//! Commit one authorized recovery leaf and the exact slot shift in one PLAN transaction.

use std::collections::{BTreeMap, BTreeSet};

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    plan_finalization::{CompletedLeaf, Placement, completed_leaves_match, ordinary_leaf, valid_completed_leaves},
    plan_storage::LOCK_ATTEMPT,
};

#[derive(Deserialize)]
struct BlockedLeaf {
    id: String,
    revision: i32,
    step: i32,
    cost: f64,
    evidence: Value,
}

#[derive(Deserialize)]
struct SuffixLeaf {
    id: String,
    step: i32,
    revision: i32,
}

#[derive(Deserialize)]
pub(super) struct SpliceBlockedRecovery {
    parent: String,
    lease: String,
    revision: i32,
    original_plan: Value,
    original_data: Value,
    base_cost: f64,
    cost: f64,
    inserted: Value,
    rationale: String,
    blocked: BlockedLeaf,
    suffix: Vec<SuffixLeaf>,
    actor: Option<i32>,
}

fn historical_blocker(evidence: &Value) -> bool {
    let feedback = evidence["feedback"].as_str().map(str::trim).unwrap_or_default();
    let outcome = if feedback.is_empty() {
        evidence["result"].as_str().map(str::trim).unwrap_or_default()
    } else {
        feedback
    };
    evidence["success"] == true && evidence["recovered"] != true && evidence["skipped"] != true
        && evidence["objective_blocker"].as_str().is_none_or(|value| value.trim().is_empty())
        && outcome.get(..8).is_some_and(|prefix| prefix.eq_ignore_ascii_case("BLOCKED:"))
}

impl SpliceBlockedRecovery {
    pub(super) fn validate(&self) -> bool {
        // The existing IPC contract has no authority for a completed prefix.
        self.validate_at(&[])
    }

    fn validate_at(&self, prefix: &[CompletedLeaf]) -> bool {
        let Some(plan) = self.original_plan.as_object() else { return false };
        let Some(steps) = plan.get("steps").and_then(Value::as_array) else { return false };
        let state = &self.original_data["blocked_recovery"];
        let mut ids = BTreeSet::new();
        let mut slots = BTreeSet::new();
        self.parent != self.blocked.id && self.revision > 0 && self.blocked.revision > 0
            && usize::try_from(self.blocked.step).ok() == Some(prefix.len())
            && valid_completed_leaves(prefix, prefix.len(), &self.parent, Some(&self.blocked.id), Placement::Flat)
            && self.blocked.cost.is_finite() && self.blocked.cost >= 0.0 && historical_blocker(&self.blocked.evidence)
            && (1..250).contains(&steps.len()) && steps.len() == prefix.len() + self.suffix.len() + 1
            && plan.get("cursor").and_then(Value::as_u64) == Some(prefix.len() as u64)
            && plan.get("collection").is_none_or(Value::is_null)
            && plan.get("failure_task_id").is_none_or(Value::is_null)
            && steps.iter().all(ordinary_leaf) && ordinary_leaf(&self.inserted)
            && state["status"] == "planning" && state["blocked_task_id"].as_str() == Some(self.blocked.id.as_str())
            && self.original_data.get("pause_reasons")
                .is_none_or(|value| value.is_null() || value.as_array().is_some_and(Vec::is_empty))
            && self.rationale.chars().count() <= 2000
            && self.base_cost.is_finite() && self.base_cost >= 0.0 && self.cost >= 0.0
            && (self.base_cost + self.cost).is_finite()
            && self.suffix.iter().all(|leaf| {
                leaf.id != self.parent && leaf.id != self.blocked.id && ids.insert(leaf.id.as_str())
                    && leaf.step > self.blocked.step && (leaf.step as usize) < steps.len()
                    && slots.insert(leaf.step) && leaf.revision > 0
            })
    }

    fn projected(&self) -> (String, String) {
        let mut plan = self.original_plan.clone();
        let next = self.blocked.step as usize + 1;
        plan["steps"].as_array_mut().expect("validated recovery plan").insert(next, self.inserted.clone());
        plan["cursor"] = json!(next);
        let mut data = self.original_data.clone();
        data["blocked_recovery"]["status"] = json!("replan");
        data["blocked_recovery"]["rationale"] = json!(self.rationale);
        data["blocked_recovery"]["inserted_steps"] = json!(1);
        (plan.to_string(), data.to_string())
    }
}

const LOCK_PARENT: &str = "
    SELECT t.revision, t.agent_id,
        t.plan IS NOT DISTINCT FROM $3::text::jsonb AND t.data IS NOT DISTINCT FROM $4::text::jsonb
            AND t.cost = $5 AS source_matches,
        t.plan IS NOT DISTINCT FROM $6::text::jsonb AND t.data IS NOT DISTINCT FROM $7::text::jsonb
            AND t.cost = $8 AS projected
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.parent_id IS NULL AND t.lease_token = $2::text::uuid
      AND t.lease_expires_at > clock_timestamp() AND t.status = 'PLAN' AND NOT t.paused
      AND NOT t.cancel_requested AND t.deleted_at IS NULL
    FOR UPDATE";

const LOCK_CHILDREN: &str = "
    SELECT t.id::text AS identity, t.revision, t.agent_id, t.data->'plan_step' AS step,
        t.status::text AS phase, t.paused, t.cancel_requested, t.lease_token IS NOT NULL AS leased,
        coalesce(t.plan, 'null'::jsonb) IN ('null'::jsonb, '{}'::jsonb) AS leaf,
        jsonb_typeof(t.data->'pause_reasons') = 'array' AND (t.data->'pause_reasons') ? 'plan' AS plan_held,
        t.cost,
        jsonb_build_object('label',t.label, 'feedback',t.feedback, 'result',t.execution_result->'result',
            'success',t.execution_result->'success', 'tools_used',t.execution_result->'tools_used',
            'objective_blocker',t.data->'objective_blocker', 'skipped',t.data->'plan_skipped',
            'recovered',t.data->'plan_blocked_recovered') = $2::text::jsonb AS evidence_matches
    FROM public.tasks t WHERE t.parent_id = $1::text::uuid AND t.deleted_at IS NULL
    ORDER BY t.id LIMIT 250 FOR NO KEY UPDATE";

const UPDATE_PARENT: &str = "
    UPDATE public.tasks t
    SET plan = $4::text::jsonb, data = $5::text::jsonb, cost = $6,
        revision = t.revision + 1, updated_at = clock_timestamp(), updated_by = coalesce($7, t.updated_by)
    WHERE t.id = $1::text::uuid AND t.lease_token = $2::text::uuid AND t.revision = $3
      AND t.lease_expires_at > clock_timestamp()
    RETURNING t.revision";

const UPDATE_CHILDREN: &str = "
    UPDATE public.tasks t
    SET data = CASE WHEN s.step = $4::integer THEN jsonb_set(t.data, '{plan_blocked_recovered}', 'true'::jsonb)
                    ELSE jsonb_set(t.data, '{plan_step}', to_jsonb(s.step + 1)) END,
        revision = t.revision + 1, updated_at = clock_timestamp(), updated_by = coalesce($3, t.updated_by)
    FROM jsonb_to_recordset($2::text::jsonb) AS s (id uuid, step integer)
    WHERE t.parent_id = $1::text::uuid AND t.id = s.id";

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    request: SpliceBlockedRecovery,
) -> Result<Value, Error> {
    apply_with_prefix(tx, request, &[]).await
}

pub(super) async fn apply_standalone(
    tx: &mut Transaction<'_, Postgres>, request: Value, prefix: Vec<Value>,
) -> Result<Value, Error> {
    let request: SpliceBlockedRecovery = serde_json::from_value(request)
        .map_err(|_| Error::Protocol("invalid standalone PLAN recovery splice".into()))?;
    let prefix: Vec<CompletedLeaf> = serde_json::from_value(Value::Array(prefix))
        .map_err(|_| Error::Protocol("invalid standalone PLAN recovery prefix".into()))?;
    if !request.validate_at(&prefix) {
        return Err(Error::Protocol("invalid standalone PLAN recovery placement".into()));
    }
    apply_with_prefix(tx, request, &prefix).await
}

async fn apply_with_prefix(
    tx: &mut Transaction<'_, Postgres>, request: SpliceBlockedRecovery, prefix: &[CompletedLeaf],
) -> Result<Value, Error> {
    let stale = || json!({"state": "stale"});
    let (plan, data) = request.projected();
    let cost = request.base_cost + request.cost;
    let Some(parent) = query(LOCK_PARENT)
        .bind(&request.parent).bind(&request.lease).bind(request.original_plan.to_string())
        .bind(request.original_data.to_string()).bind(request.base_cost).bind(&plan).bind(&data).bind(cost)
        .fetch_optional(&mut **tx).await?
    else { return Ok(stale()) };
    let revision: i32 = parent.try_get("revision")?;
    let replay = request.revision.checked_add(1) == Some(revision) && parent.try_get::<bool, _>("projected")?;
    if !replay {
        if revision != request.revision || !parent.try_get::<bool, _>("source_matches")? {
            return Ok(stale());
        }
        let agent: Option<i32> = parent.try_get("agent_id")?;
        let children = query(LOCK_CHILDREN).bind(&request.parent).bind(request.blocked.evidence.to_string())
            .fetch_all(&mut **tx).await?;
        if children.len() != prefix.len() + request.suffix.len() + 1
            || (!prefix.is_empty() && !completed_leaves_match(tx, &request.parent, prefix,
                agent, Some(request.blocked.step), Placement::Flat).await?)
        {
            return Ok(stale());
        }
        let suffix: BTreeMap<_, _> = request.suffix.iter().map(|leaf| (leaf.id.as_str(), leaf)).collect();
        for row in children {
            let id: String = row.try_get("identity")?;
            let phase: String = row.try_get("phase")?;
            let step = row.try_get::<Option<Value>, _>("step")?.and_then(|value| value.as_i64());
            let observed_revision: i32 = row.try_get("revision")?;
            if row.try_get::<Option<i32>, _>("agent_id")? != agent || !row.try_get::<bool, _>("leaf")?
                || row.try_get::<bool, _>("leased")? || row.try_get::<bool, _>("cancel_requested")?
            {
                return Ok(stale());
            }
            if id == request.blocked.id {
                if phase != "SUCCESS" || step != Some(i64::from(request.blocked.step)) || observed_revision != request.blocked.revision
                    || row.try_get::<f64, _>("cost")? != request.blocked.cost || !row.try_get::<bool, _>("evidence_matches")?
                {
                    return Ok(stale());
                }
            } else if step.is_none_or(|step| step >= i64::from(request.blocked.step)) {
                let Some(leaf) = suffix.get(id.as_str()) else { return Ok(stale()) };
                if !matches!(phase.as_str(), "PLAN" | "DISPATCH") || step != Some(i64::from(leaf.step))
                    || observed_revision != leaf.revision || !row.try_get::<bool, _>("paused")?
                    || row.try_get::<Option<bool>, _>("plan_held")? != Some(true)
                {
                    return Ok(stale());
                }
            }
        }
    }
    if query_scalar::<_, i32>(LOCK_ATTEMPT).bind(&request.parent).bind(&request.lease)
        .fetch_optional(&mut **tx).await?.is_none()
    {
        return Ok(stale());
    }
    if replay {
        let live = query_scalar::<_, bool>(
            "SELECT lease_expires_at > clock_timestamp() FROM public.tasks WHERE id = $1::text::uuid",
        ).bind(&request.parent).fetch_one(&mut **tx).await?;
        return Ok(if live { json!({"state": "replayed"}) } else { stale() });
    }
    let actor = request.actor.filter(|actor| *actor != 0);
    if query_scalar::<_, i32>(UPDATE_PARENT).bind(&request.parent).bind(&request.lease).bind(revision)
        .bind(plan).bind(data).bind(cost).bind(actor).fetch_optional(&mut **tx).await?.is_none()
    {
        return Ok(stale());
    }
    let edits = std::iter::once(json!({"id": request.blocked.id, "step": request.blocked.step})).chain(
        request.suffix.iter().map(|leaf| json!({"id": leaf.id, "step": leaf.step})),
    ).collect::<Vec<_>>();
    if query(UPDATE_CHILDREN).bind(&request.parent).bind(json!(edits).to_string()).bind(actor)
        .bind(request.blocked.step)
        .execute(&mut **tx).await?.rows_affected() != edits.len() as u64
    {
        return Err(Error::Protocol("PLAN recovery lost a locked child".into()));
    }
    Ok(json!({"state": "installed"}))
}
