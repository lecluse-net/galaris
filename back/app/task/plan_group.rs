//! Bootstrap an already materialized initial PLAN branch without claiming its children.

use chrono::{DateTime, Utc};
use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::plan_activation::{
    ChildTransition, LOCK_CHILD, LOCK_PARENT, LOCK_PLAN_ATTEMPT, PARK_PARENT, reasons, valid_context,
};
use crate::timing;

#[derive(Deserialize)]
pub(super) struct ActivateInitialGroup {
    parent: String,
    parent_revision: i32,
    step: i32,
    root_step: Value,
    group: String,
    group_revision: i32,
    first_step: Value,
    leaf: String,
    leaf_revision: i32,
    lease: String,
    operation_id: String,
    group_context: Map<String, Value>,
    leaf_context: Map<String, Value>,
    subgroup: Option<Subgroup>,
    actor: Option<i32>,
}

#[derive(Deserialize)]
struct Subgroup {
    id: String,
    revision: i32,
    first_step: Value,
    context: Map<String, Value>,
}

fn first_step(step: &Value) -> Option<&Value> {
    step.get("steps").and_then(Value::as_array).and_then(|steps| steps.first())
}

impl ActivateInitialGroup {
    pub(super) fn validate(&self, recursive: bool) -> bool {
        let leaf_step = self.subgroup.as_ref().map_or(&self.first_step, |group| &group.first_step);
        self.parent != self.group
            && self.parent != self.leaf
            && self.group != self.leaf
            && self.parent_revision > 0
            && self.group_revision > 0
            && self.leaf_revision > 0
            && self.step >= 0
            && self.operation_id.len() == 36
            && first_step(&self.root_step) == Some(&self.first_step)
            && recursive == self.subgroup.is_some()
            && self.subgroup.as_ref().is_none_or(|subgroup| {
                subgroup.id != self.parent && subgroup.id != self.group && subgroup.id != self.leaf
                    && subgroup.revision > 0 && first_step(&self.first_step) == Some(&subgroup.first_step)
                    && self.root_step.get("collection").is_none_or(Value::is_null)
                    && self.first_step.get("collection").is_none_or(Value::is_null)
                    && valid_context(&subgroup.context)
            })
            && leaf_step.is_object()
            && leaf_step.get("steps").is_none_or(|steps| steps.is_null() || steps.as_array().is_some_and(Vec::is_empty))
            && leaf_step.get("collection").is_none_or(Value::is_null)
            && valid_context(&self.group_context)
            && valid_context(&self.leaf_context)
    }

    fn receipt(&self, attempt_number: i32) -> Value {
        // Keep only the retry identity in Task data, no lease credential or
        // extra copy of the admitted plan and context.
        let mut receipt = json!({
            "kind": "initial_group", "id": self.operation_id, "step": self.step,
            "attempt": attempt_number, "parent_revision": self.parent_revision,
            "group": self.group, "group_revision": self.group_revision,
            "leaf": self.leaf, "leaf_revision": self.leaf_revision,
        });
        if let Some(subgroup) = &self.subgroup {
            receipt["subgroup"] = json!({"id": subgroup.id, "revision": subgroup.revision});
        }
        receipt
    }
}

const LOCK_GROUP: &str = r#"
    SELECT t.revision, t.paused, t.status::text AS phase, t.cancel_requested, t.agent_id,
           t.lease_token IS NOT NULL AS leased, t.data->'pause_reasons' AS pauses,
           t.lifecycle_timing AS timing, coalesce(t.plan->>'cursor', '0') AS cursor,
           t.plan->'steps'->0 AS step_snapshot,
           to_char(t.next_attempt_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS next
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.parent_id = $2::text::uuid
      AND t.data->>'plan_step' = $3::integer::text AND t.deleted_at IS NULL
      AND jsonb_typeof(t.plan->'steps') = 'array' AND NOT (t.plan ? 'collection')
    FOR NO KEY UPDATE"#;

fn ready_child(row: &galaris_database::PgRow, revision: i32) -> Result<Option<Vec<String>>, Error> {
    let Some(pauses) = reasons(row)? else { return Ok(None) };
    if row.try_get::<i32, _>("revision")? != revision
        || row.try_get::<bool, _>("leased")?
        || row.try_get::<bool, _>("cancel_requested")?
        || !row.try_get::<bool, _>("paused")?
        || pauses.iter().any(|reason| reason == "user")
        || !pauses.iter().any(|reason| reason == "plan")
    {
        return Ok(None);
    }
    Ok(Some(pauses))
}

fn ready_group(row: &galaris_database::PgRow, revision: i32) -> Result<Option<Vec<String>>, Error> {
    if row.try_get::<&str, _>("phase")? != "PLAN" || row.try_get::<&str, _>("cursor")? != "0" {
        return Ok(None);
    }
    ready_child(row, revision)
}

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    request: ActivateInitialGroup,
) -> Result<Value, Error> {
    let stale = || json!({"state": "stale"});
    // Lock strictly down the admitted branch, then the parent's own attempt.
    let Some(parent) = query(LOCK_PARENT)
        .bind(&request.parent).bind(&request.lease).bind(request.step)
        .fetch_optional(&mut **tx).await?
    else { return Ok(stale()) };
    if parent.try_get::<Value, _>("step_snapshot")? != request.root_step {
        return Ok(stale());
    }
    let Some(mut parent_pauses) = reasons(&parent)? else { return Ok(stale()) };
    if parent_pauses.iter().any(|reason| reason == "user") {
        return Ok(stale());
    }
    let Some(group) = query(LOCK_GROUP)
        .bind(&request.group).bind(&request.parent).bind(request.step)
        .fetch_optional(&mut **tx).await?
    else { return Ok(stale()) };
    if group.try_get::<Option<Value>, _>("step_snapshot")?.as_ref() != Some(&request.first_step) {
        return Ok(stale());
    }
    let agent = parent.try_get::<Option<i32>, _>("agent_id")?;
    if agent != group.try_get::<Option<i32>, _>("agent_id")? {
        return Ok(stale());
    }
    let (subgroup, leaf_parent) = if let Some(requested) = &request.subgroup {
        let Some(row) = query(LOCK_GROUP)
            .bind(&requested.id)
            .bind(&request.group)
            .bind(0_i32)
            .fetch_optional(&mut **tx)
            .await?
        else { return Ok(stale()) };
        if agent != row.try_get::<Option<i32>, _>("agent_id")?
            || row.try_get::<Option<Value>, _>("step_snapshot")?.as_ref() != Some(&requested.first_step)
        {
            return Ok(stale());
        }
        (Some(row), &requested.id)
    } else {
        (None, &request.group)
    };
    let Some(leaf) = query(LOCK_CHILD)
        .bind(&request.leaf).bind(leaf_parent).bind(0_i32)
        .fetch_optional(&mut **tx).await?
    else { return Ok(stale()) };
    if agent != leaf.try_get::<Option<i32>, _>("agent_id")? {
        return Ok(stale());
    }
    let Some(attempt_number) = query_scalar::<_, i32>(LOCK_PLAN_ATTEMPT)
        .bind(&request.parent).bind(&request.lease).fetch_optional(&mut **tx).await?
    else { return Ok(stale()) };
    let receipt = request.receipt(attempt_number);
    if parent.try_get::<Option<Value>, _>("receipt")?.as_ref() == Some(&receipt) {
        let live = query_scalar::<_, bool>(
            "SELECT lease_expires_at > clock_timestamp() FROM public.tasks WHERE id = $1::text::uuid",
        )
        .bind(&request.parent).fetch_one(&mut **tx).await?;
        return Ok(if live { json!({"state": "replayed"}) } else { stale() });
    }
    if parent.try_get::<i32, _>("revision")? != request.parent_revision || parent.try_get::<bool, _>("paused")?
        || !matches!(leaf.try_get::<&str, _>("phase")?, "PLAN" | "DISPATCH")
    {
        return Ok(stale());
    }
    let Some(group_pauses) = ready_group(&group, request.group_revision)? else { return Ok(stale()) };
    let subgroup_pauses = if let Some((row, requested)) = subgroup.as_ref().zip(request.subgroup.as_ref()) {
        let Some(pauses) = ready_group(row, requested.revision)? else { return Ok(stale()) };
        Some(pauses)
    } else {
        None
    };
    let Some(mut leaf_pauses) = ready_child(&leaf, request.leaf_revision)? else { return Ok(stale()) };
    if !parent_pauses.iter().any(|reason| reason == "plan") {
        parent_pauses.push("plan".into());
    }
    leaf_pauses.retain(|reason| reason != "plan");
    let now: DateTime<Utc> = std::time::SystemTime::now().into();
    let parent_timing = timing::transition(parent.try_get("timing")?, "PLAN", true, true, false, None, now);
    let actor = request.actor.filter(|actor| *actor != 0);
    let written = query_scalar::<_, i32>(PARK_PARENT)
        .bind(&request.parent).bind(&request.lease).bind(json!(parent_pauses).to_string())
        .bind(receipt.to_string()).bind(parent_timing.map(|value| value.to_string())).bind(actor)
        .fetch_optional(&mut **tx).await?;
    if written.is_none() {
        return Ok(stale());
    }
    ChildTransition {
        id: &request.group,
        phase: "PLAN",
        context: request.group_context,
        pauses: group_pauses,
        row: &group,
        now,
        actor,
    }
    .apply(tx)
    .await?;
    if let Some(((row, requested), pauses)) = subgroup.as_ref().zip(request.subgroup).zip(subgroup_pauses) {
        ChildTransition {
            id: &requested.id,
            phase: "PLAN",
            context: requested.context,
            pauses,
            row,
            now,
            actor,
        }
        .apply(tx)
        .await?;
    }
    ChildTransition {
        id: &request.leaf,
        phase: "DISPATCH",
        context: request.leaf_context,
        pauses: leaf_pauses,
        row: &leaf,
        now,
        actor,
    }
    .apply(tx)
    .await?;
    Ok(json!({"state": "activated"}))
}
