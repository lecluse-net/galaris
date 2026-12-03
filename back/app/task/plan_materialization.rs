//! Commit a bounded batch of prepared PLAN children under the exact surrounding claim.

use std::collections::{BTreeMap, BTreeSet};

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar, sanitize_jsonb};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Deserialize)]
pub(super) struct Materialize {
    parent: String,
    lease: String,
    revision: i32,
    scope: Value,
    messages: Option<Vec<Value>>,
    children: Vec<Child>,
    actor: Option<i32>,
    anchor: Option<Anchor>,
}

#[derive(Deserialize)]
struct Anchor {
    id: String,
    revision: i32,
    step: i32,
    scope: Value,
    step_snapshot: Value,
}

#[derive(Deserialize, Serialize)]
struct Child {
    id: String,
    index: i32,
    label: String,
    objective: Option<String>,
    media_type: String,
    phase: String,
    ai: bool,
    effort: String,
    reasoning_effort: Option<String>,
    goal: Option<String>,
    topic: Option<String>,
    contact: Option<String>,
    requester: Option<i32>,
    connection: Option<i32>,
    platform: Option<String>,
    room: Option<String>,
    data: Map<String, Value>,
    plan: Option<Map<String, Value>>,
}

impl Materialize {
    pub(super) fn validate(&self, descendants: bool) -> bool {
        let mut indexes = BTreeSet::new();
        let mut identities = BTreeSet::new();
        self.revision > 0
            && !self.children.is_empty()
            && descendants == self.anchor.is_some()
            && self.anchor.as_ref().is_none_or(|anchor| {
                anchor.id != self.parent && anchor.revision > 0 && anchor.step >= 0
                    && anchor.step_snapshot.get("collection").is_none_or(Value::is_null)
                    && anchor.step_snapshot.get("steps").and_then(Value::as_array).is_some_and(|steps| {
                        !steps.is_empty() && steps.len() <= 250 && self.children.len() <= steps.len()
                            && steps.iter().all(ordinary_leaf_step)
                    })
            })
            && self.children.iter().all(|child| {
                child.id.len() == 36
                    && child.id != self.parent
                    && identities.insert(&child.id)
                    && child.index >= 0
                    && indexes.insert(child.index)
                    && child.data.get("plan_step").and_then(Value::as_i64) == Some(i64::from(child.index))
                    && child.data.get("pause_reasons").and_then(Value::as_array).is_some_and(|reasons| {
                        reasons.iter().any(|reason| reason == "plan")
                            && reasons.iter().all(|reason| reason.is_string() && reason != "user")
                    })
                    && matches!(child.effort.as_str(), "standard" | "high")
                    && (!descendants || (child.plan.is_none()
                        && child.data.get("execution_scope").unwrap_or(&Value::Null) == &self.scope))
                    && match (&child.plan, child.phase.as_str()) {
                        (None, "DISPATCH") => true,
                        (Some(plan), "PLAN") => plan.get("steps").is_some_and(Value::is_array)
                            && plan.get("cursor").and_then(Value::as_i64) == Some(0),
                        _ => false,
                    }
            })
    }
}

fn ordinary_leaf_step(step: &Value) -> bool {
    step.is_object()
        && step.get("collection").is_none_or(Value::is_null)
        && step.get("steps").is_none_or(|steps| steps.is_null() || steps.as_array().is_some_and(Vec::is_empty))
}

const LOCK_PARENT: &str = "
    SELECT t.plan->'steps' AS steps, t.data->'execution_scope' AS scope
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.lease_token = $2::text::uuid AND t.revision = $3
      AND t.status = 'PLAN' AND NOT t.paused AND NOT t.cancel_requested AND t.deleted_at IS NULL
      AND t.lease_expires_at > clock_timestamp()
    FOR NO KEY UPDATE";

const LOCK_ANCHOR: &str = "
    SELECT t.agent_id, t.plan->'steps'->($4::integer) AS step_snapshot, t.data->'execution_scope' AS scope
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.lease_token = $2::text::uuid AND t.revision = $3
      AND t.status = 'PLAN' AND NOT t.paused AND NOT t.cancel_requested AND t.deleted_at IS NULL
      AND t.lease_expires_at > clock_timestamp() AND coalesce(t.plan->>'cursor', '0') = $4::integer::text
      AND jsonb_typeof(t.plan->'steps') = 'array'
    FOR NO KEY UPDATE";

const LOCK_UNLEASED_GROUP: &str = "
    SELECT t.plan->'steps' AS steps, t.data->'execution_scope' AS scope
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.revision = $2 AND t.parent_id = $3::text::uuid
      AND t.agent_id IS NOT DISTINCT FROM $4::integer AND t.data->>'plan_step' = $5::integer::text
      AND t.status = 'PLAN' AND t.paused AND t.lease_token IS NULL
      AND NOT t.cancel_requested AND t.deleted_at IS NULL
      AND jsonb_typeof(t.data->'pause_reasons') = 'array'
      AND (t.data->'pause_reasons') ? 'plan' AND NOT ((t.data->'pause_reasons') ? 'user')
      AND jsonb_typeof(t.plan->'steps') = 'array' AND coalesce(t.plan->>'cursor', '0') = '0'
      AND t.plan - ARRAY['steps', 'cursor', 'tool_catalog_version']::text[] = '{}'::jsonb
    FOR NO KEY UPDATE";

const EXISTING: &str = "
    SELECT id::text AS identity, data->'plan_step' AS step
    FROM public.tasks WHERE parent_id = $1::text::uuid AND deleted_at IS NULL
    ORDER BY created_at, id";

const INSERT_CHILDREN: &str = "
    INSERT INTO public.tasks (
        id, parent_id, label, objective, objective_media_type, status, paused, ai, effort, cost,
        reasoning_effort_override, agent_id, goal_id, topic_id, contact_memory_item_id,
        requester_user_id, messenger_connection_id, message_platform, message_group_id,
        data, messages, plan, lifecycle_timing, created_at, created_by, updated_by
    )
    SELECT c.id, p.id, c.label, c.objective, c.media_type, c.phase::public.taskstatus,
        true, c.ai, c.effort, 0.0, c.reasoning_effort, p.agent_id, c.goal, c.topic, c.contact,
        c.requester, c.connection, c.platform, c.room, c.data, $4::text::jsonb, c.plan,
        jsonb_build_object('since', instant.at, 'observed_since', instant.at, 'enqueued_at', instant.at,
            'state', 'external_wait', 'phase', c.phase, 'until', NULL, 'seconds', '{}'::jsonb, 'phases', '{}'::jsonb),
        instant.at + c.index * interval '1 microsecond', $5, $5
    FROM public.tasks p JOIN public.tasks holder ON holder.id = $6::text::uuid
    CROSS JOIN jsonb_to_recordset($3::text::jsonb) AS c(
        id uuid, label text, objective text, media_type text, phase text, ai boolean, effort text,
        reasoning_effort text, goal uuid, topic uuid, contact uuid, requester integer,
        connection integer, platform text, room text, data jsonb, plan jsonb, index integer
    ) CROSS JOIN (SELECT clock_timestamp() AS at) instant
    WHERE p.id = $1::text::uuid AND holder.lease_token = $2::text::uuid AND holder.lease_expires_at > instant.at
    ORDER BY c.index";

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    request: Materialize,
) -> Result<Value, Error> {
    let stale = || json!({"state": "stale"});
    // The policy and lease belong to the anchor. The group is only a target
    // row, locked strictly after its actual parent, never a new lease holder.
    let (parent, holder) = if let Some(anchor) = &request.anchor {
        let Some(row) = query(LOCK_ANCHOR)
            .bind(&anchor.id).bind(&request.lease).bind(anchor.revision).bind(anchor.step)
            .fetch_optional(&mut **tx).await?
        else { return Ok(stale()) };
        if row.try_get::<Option<Value>, _>("scope")?.unwrap_or(Value::Null) != anchor.scope
            || row.try_get::<Option<Value>, _>("step_snapshot")?.as_ref() != Some(&anchor.step_snapshot)
        {
            return Ok(stale());
        }
        let agent_id: Option<i32> = row.try_get("agent_id")?;
        (query(LOCK_UNLEASED_GROUP)
            .bind(&request.parent).bind(request.revision).bind(&anchor.id).bind(agent_id).bind(anchor.step)
            .fetch_optional(&mut **tx).await?, &anchor.id)
    } else {
        (query(LOCK_PARENT)
            .bind(&request.parent).bind(&request.lease).bind(request.revision)
            .fetch_optional(&mut **tx).await?, &request.parent)
    };
    let Some(parent) = parent else {
        return Ok(stale());
    };
    let scope = parent.try_get::<Option<Value>, _>("scope")?.unwrap_or(Value::Null);
    if scope != request.scope {
        return Ok(stale());
    }
    let raw_steps = parent.try_get::<Option<Value>, _>("steps")?;
    if request.anchor.as_ref().is_some_and(|anchor| anchor.step_snapshot.get("steps") != raw_steps.as_ref()) {
        return Ok(stale());
    }
    let Some(steps) = raw_steps.as_ref().and_then(Value::as_array) else {
        return Ok(stale());
    };
    let active = query_scalar::<_, i32>(super::plan_storage::LOCK_ATTEMPT)
        .bind(holder)
        .bind(&request.lease)
        .fetch_optional(&mut **tx)
        .await?
        .is_some();
    if !active {
        return Ok(stale());
    }
    let mut identities = BTreeMap::<i32, String>::new();
    for existing in query(EXISTING).bind(&request.parent).fetch_all(&mut **tx).await? {
        let step = existing.try_get::<Option<Value>, _>("step")?;
        let Some(index) = step.as_ref().and_then(Value::as_i64).and_then(|i| i32::try_from(i).ok()) else {
            return Ok(stale());
        };
        if usize::try_from(index).is_ok_and(|idx| idx < steps.len()) {
            identities.entry(index).or_insert(existing.try_get("identity")?);
        }
    }
    let mut inserted = Vec::new();
    let mut created = Vec::new();
    for child in request.children {
        if !usize::try_from(child.index).is_ok_and(|idx| idx < steps.len()) {
            return Ok(stale());
        }
        if let Some(identity) = identities.get(&child.index) {
            // Same prepared ID after a lost ACK, or a more recent authorized
            // writer already filled this slot before we locked the parent.
            if identity == &child.id {
                created.push(child.id);
            }
        } else {
            identities.insert(child.index, child.id.clone());
            created.push(child.id.clone());
            inserted.push(child);
        }
    }
    if identities.len() != steps.len() {
        return Ok(stale());
    }
    if inserted.is_empty() {
        let live = query_scalar::<_, bool>(
            "SELECT lease_expires_at > clock_timestamp() FROM public.tasks WHERE id = $1::text::uuid",
        )
        .bind(holder)
        .fetch_one(&mut **tx)
        .await?;
        return Ok(if live {
            json!({"state": "replayed", "children": identities.into_values().collect::<Vec<_>>(), "created": created})
        } else {
            stale()
        });
    }
    let mut rows = json!(inserted);
    let mut messages = request.messages.map(|value| json!(value));
    sanitize_jsonb(&mut rows);
    if let Some(messages) = &mut messages {
        sanitize_jsonb(messages);
    }
    let written = query(INSERT_CHILDREN)
        .bind(&request.parent)
        .bind(&request.lease)
        .bind(rows.to_string())
        .bind(messages.map(|value| value.to_string()))
        .bind(request.actor.filter(|actor| *actor != 0))
        .bind(holder)
        .execute(&mut **tx)
        .await?;
    if written.rows_affected() != inserted.len() as u64 {
        return Ok(stale());
    }
    Ok(json!({"state": "materialized", "children": identities.into_values().collect::<Vec<_>>(), "created": created}))
}
