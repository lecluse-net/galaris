//! Advance an ordinary root cursor and release its exact adjacent PLAN leaf.

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::{
    plan_activation::{ChildTransition, LOCK_CHILD, LOCK_PLAN_ATTEMPT, reasons, valid_context},
    plan_finalization::{CompletedLeaf, Placement, completed_leaves_match, valid_completed_leaves},
    scheduler_outcome::clock,
    timing,
};

#[derive(Deserialize)]
pub(super) struct AdvanceLeaf {
    parent: String,
    parent_revision: i32,
    lease: String,
    child: String,
    child_revision: i32,
    operation_id: String,
    step: i32,
    original_plan: Value,
    original_data: Value,
    completed: Vec<CompletedLeaf>,
    context: Map<String, Value>,
    actor: Option<i32>,
}

impl AdvanceLeaf {
    pub(super) fn validate(&self) -> bool {
        self.validate_at(Placement::Flat)
    }

    fn validate_at(&self, placement: Placement<'_>) -> bool {
        let Some(plan) = self.original_plan.as_object() else { return false };
        let Some(steps) = plan.get("steps").and_then(Value::as_array) else { return false };
        let Ok(step) = usize::try_from(self.step) else { return false };
        self.parent != self.child
            && self.parent_revision > 0 && self.child_revision > 0 && self.operation_id.len() == 36
            && 0 < step && step < steps.len()
            && plan.get("cursor").and_then(Value::as_u64) == Some((step - 1) as u64)
            && (if let Some(discovery)=placement.discovery() {
                plan.get("collection").is_some_and(Value::is_object)
                    && plan.get("inventory").and_then(|inventory| inventory["items"].as_array()).is_some_and(|items| {
                        steps.len() <= items.len() + 1 && items.len() <= crate::plan_collection::MAX_INVENTORY_ITEMS
                    })
                    && self.completed.iter().any(|leaf| leaf.is_step(0,discovery))
            } else {
                steps.len() <= 250 && plan.get("collection").is_none_or(Value::is_null)
            })
            && plan.get("failure_task_id").is_none_or(Value::is_null)
            && placement.supports_steps(steps)
            && (self.original_data.is_object() || self.original_data.is_null())
            && valid_completed_leaves(&self.completed, step, &self.parent, Some(self.child.as_str()), placement)
            && valid_context(&self.context)
    }

    fn receipt(&self, attempt: i32) -> Value {
        // The attempt number identifies the generation without publishing its lease.
        json!({"id": self.operation_id, "attempt": attempt, "child": self.child, "step": self.step,
               "parent_revision": self.parent_revision, "child_revision": self.child_revision})
    }
}

const LOCK_ROOT: &str = "
    SELECT t.revision, t.agent_id, t.paused, t.data->'pause_reasons' AS pauses,
        t.data->'_plan_leaf_activation' AS receipt, t.lifecycle_timing AS timing,
        t.plan IS NOT DISTINCT FROM $3::text::jsonb
            AND coalesce(t.data, 'null'::jsonb) = $4::text::jsonb AS source_matches,
        t.plan IS NOT DISTINCT FROM jsonb_set($3::text::jsonb, '{cursor}', to_jsonb($5::integer)) AS projected
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.parent_id IS NOT DISTINCT FROM $6::text::uuid AND t.lease_token = $2::text::uuid
      AND t.status = 'PLAN' AND NOT t.cancel_requested AND t.deleted_at IS NULL
      AND t.lease_expires_at > clock_timestamp()
    FOR UPDATE";

const PARK_AND_ADVANCE: &str = "
    UPDATE public.tasks t
    SET paused = true, plan = jsonb_set(t.plan, '{cursor}', to_jsonb($7::integer)),
        data = (CASE WHEN jsonb_typeof(t.data) = 'object' THEN t.data ELSE '{}'::jsonb END)
               || jsonb_build_object('pause_reasons', $3::text::jsonb, '_plan_leaf_activation', $4::text::jsonb),
        lifecycle_timing = coalesce($5::text::jsonb, t.lifecycle_timing),
        revision = t.revision + 1, updated_at = clock_timestamp(), updated_by = coalesce($6, t.updated_by)
    WHERE t.id = $1::text::uuid AND t.lease_token = $2::text::uuid
      AND t.lease_expires_at > clock_timestamp() AND t.revision = $8
    RETURNING t.revision";

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    request: AdvanceLeaf,
) -> Result<Value, Error> {
    apply_at(tx, request, Placement::Flat).await
}

pub(super) async fn apply_standalone_group(
    tx: &mut Transaction<'_, Postgres>, request: Value, placement: Placement<'_>,
) -> Result<Value, Error> {
    let request: AdvanceLeaf = serde_json::from_value(request)
        .map_err(|_| Error::Protocol("invalid grouped PLAN advance".into()))?;
    if !request.validate_at(placement) {
        return Err(Error::Protocol("invalid grouped PLAN advance placement".into()));
    }
    apply_at(tx, request, placement).await
}

async fn apply_at(
    tx: &mut Transaction<'_, Postgres>, request: AdvanceLeaf, placement: Placement<'_>,
) -> Result<Value, Error> {
    let stale = || json!({"state": "stale"});
    let Some(parent) = query(LOCK_ROOT)
        .bind(&request.parent).bind(&request.lease).bind(request.original_plan.to_string())
        .bind(request.original_data.to_string()).bind(request.step).bind(placement.parent()).fetch_optional(&mut **tx).await?
    else { return Ok(stale()) };
    let Some(mut parent_pauses) = reasons(&parent)? else { return Ok(stale()) };
    if parent_pauses.iter().any(|reason| reason == "user") {
        return Ok(stale());
    }
    let replay = parent.try_get::<bool, _>("projected")?;
    let agent: Option<i32> = parent.try_get("agent_id")?;
    if !replay {
        if parent.try_get::<i32, _>("revision")? != request.parent_revision
            || parent.try_get::<bool, _>("paused")?
            || !parent_pauses.is_empty()
            || !parent.try_get::<bool, _>("source_matches")?
            || !completed_leaves_match(tx, &request.parent, &request.completed, agent, Some(request.step), placement).await?
        {
            return Ok(stale());
        }
    }
    let Some(child) = query(LOCK_CHILD).bind(&request.child).bind(&request.parent).bind(request.step)
        .fetch_optional(&mut **tx).await?
    else { return Ok(stale()) };
    if child.try_get::<Option<i32>, _>("agent_id")? != agent {
        return Ok(stale());
    }
    let Some(attempt) = query_scalar::<_, i32>(LOCK_PLAN_ATTEMPT).bind(&request.parent).bind(&request.lease)
        .fetch_optional(&mut **tx).await?
    else { return Ok(stale()) };
    let receipt = request.receipt(attempt);
    if replay {
        let same = parent.try_get::<Option<Value>, _>("receipt")?.as_ref() == Some(&receipt);
        let live = query_scalar::<_, bool>(
            "SELECT lease_expires_at > clock_timestamp() FROM public.tasks WHERE id = $1::text::uuid",
        ).bind(&request.parent).fetch_one(&mut **tx).await?;
        return Ok(if live && same { json!({"state": "replayed"}) } else { stale() });
    }
    let phase: String = child.try_get("phase")?;
    let Some(mut child_pauses) = reasons(&child)? else { return Ok(stale()) };
    if child.try_get::<i32, _>("revision")? != request.child_revision
        || !matches!(phase.as_str(), "PLAN" | "DISPATCH")
        || child.try_get::<bool, _>("leased")? || child.try_get::<bool, _>("cancel_requested")?
        || !child.try_get::<bool, _>("paused")?
        || child_pauses.iter().any(|reason| reason == "user")
        || !child_pauses.iter().any(|reason| reason == "plan")
    {
        return Ok(stale());
    }
    parent_pauses.push("plan".into());
    child_pauses.retain(|reason| reason != "plan");
    let now = clock(tx).await?;
    let parent_timing = timing::transition(
        parent.try_get("timing")?, "PLAN", true, true, false, None, now,
    );
    let actor = request.actor.filter(|actor| *actor != 0);
    let written = query_scalar::<_, i32>(PARK_AND_ADVANCE)
        .bind(&request.parent).bind(&request.lease).bind(json!(parent_pauses).to_string())
        .bind(receipt.to_string()).bind(parent_timing.map(|value| value.to_string())).bind(actor)
        .bind(request.step).bind(request.parent_revision).fetch_optional(&mut **tx).await?;
    if written.is_none() {
        return Ok(stale());
    }
    ChildTransition {
        id: &request.child, phase: "DISPATCH", context: request.context, pauses: child_pauses,
        row: &child, now, actor,
    }.apply(tx).await?;
    crate::plan_leaf_execution::record_release(
        tx, &request.parent, &request.child, attempt, request.step,
    ).await?;
    Ok(json!({"state": "activated"}))
}
