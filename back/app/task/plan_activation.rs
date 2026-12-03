//! Atomic activation of an already materialized PLAN leaf.

use chrono::{DateTime, Utc};
use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar, sanitize_jsonb};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::timing;

const CONTEXT_FIELDS: &[&str] = &[
    "language",
    "plan_mission",
    "plan_root_steps",
    "plan_path",
    "plan_results",
    "plan_context",
];

pub(super) fn valid_context(context: &Map<String, Value>) -> bool {
    context.len() == CONTEXT_FIELDS.len()
        && context.keys().all(|field| CONTEXT_FIELDS.contains(&field.as_str()))
}

#[derive(Deserialize)]
pub(super) struct Activate {
    parent: String,
    parent_revision: i32,
    child: String,
    child_revision: i32,
    step: i32,
    lease: String,
    operation_id: String,
    context: Map<String, Value>,
    actor: Option<i32>,
}

impl Activate {
    pub(super) fn validate(&self) -> bool {
        self.parent != self.child
            && self.parent_revision > 0
            && self.child_revision > 0
            && self.step >= 0
            && self.operation_id.len() == 36
            && valid_context(&self.context)
    }

    fn receipt(&self, attempt_number: i32) -> Value {
        // Task data is visible to authorized viewers. Never retain the
        // scheduler's lease token in the receipt.
        json!({
            "id": self.operation_id, "child": self.child, "step": self.step, "attempt": attempt_number,
            "parent_revision": self.parent_revision, "child_revision": self.child_revision,
        })
    }
}

pub(super) const LOCK_PARENT: &str = "
    SELECT t.revision, t.paused, t.data->'pause_reasons' AS pauses,
           t.data->'_plan_leaf_activation' AS receipt, t.lifecycle_timing AS timing,
           t.agent_id, t.plan->'steps'->($3::integer) AS step_snapshot
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.lease_token = $2::text::uuid
      AND t.status = 'PLAN' AND NOT t.cancel_requested AND t.deleted_at IS NULL
      AND t.lease_expires_at > clock_timestamp()
      AND coalesce(t.plan->>'cursor', '0') = $3::integer::text
      AND jsonb_typeof(t.plan->'steps') = 'array'
      AND t.plan->'steps'->($3::integer) IS NOT NULL
    FOR NO KEY UPDATE";

pub(super) const LOCK_CHILD: &str = r#"
    SELECT t.revision, t.paused, t.status::text AS phase, t.cancel_requested,
           t.lease_token IS NOT NULL AS leased, t.data->'pause_reasons' AS pauses, t.agent_id,
           t.lifecycle_timing AS timing,
           to_char(t.next_attempt_at AT TIME ZONE 'UTC',
                   'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS next
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.parent_id = $2::text::uuid
      AND t.data->>'plan_step' = $3::integer::text AND t.deleted_at IS NULL
      AND coalesce(t.plan, 'null'::jsonb) IN ('null'::jsonb, '{}'::jsonb)
    FOR NO KEY UPDATE"#;

pub(super) const LOCK_PLAN_ATTEMPT: &str = "
    SELECT a.attempt_number FROM public.task_attempts a
    WHERE a.task_id = $1::text::uuid AND a.lease_token = $2::text::uuid
      AND a.phase = 'PLAN' AND a.status = 'CLAIMED' AND a.finished_at IS NULL
    FOR NO KEY UPDATE";

pub(super) const PARK_PARENT: &str = "
    UPDATE public.tasks t SET paused = true,
        data = (CASE WHEN jsonb_typeof(t.data) = 'object' THEN t.data ELSE '{}'::jsonb END)
               || jsonb_build_object('pause_reasons', $3::text::jsonb, '_plan_leaf_activation', $4::text::jsonb),
        lifecycle_timing = coalesce($5::text::jsonb, t.lifecycle_timing),
        revision = t.revision + 1, updated_at = clock_timestamp(), updated_by = coalesce($6, t.updated_by)
    WHERE t.id = $1::text::uuid AND t.lease_token = $2::text::uuid
      AND t.lease_expires_at > clock_timestamp()
    RETURNING t.revision";

const WRITE_CHILD: &str = "
    UPDATE public.tasks t SET status = $7::text::public.taskstatus, paused = $2,
        data = ((CASE WHEN jsonb_typeof(t.data) = 'object' THEN t.data ELSE '{}'::jsonb END)
               - $3::text[]) || $4::text::jsonb,
        lifecycle_timing = coalesce($5::text::jsonb, t.lifecycle_timing),
        revision = t.revision + 1, updated_at = clock_timestamp(), updated_by = coalesce($6, t.updated_by)
    WHERE t.id = $1::text::uuid";

pub(super) fn reasons(row: &galaris_database::PgRow) -> Result<Option<Vec<String>>, Error> {
    match row.try_get::<Option<Value>, _>("pauses")? {
        None | Some(Value::Null) => Ok(Some(Vec::new())),
        Some(value) => Ok(serde_json::from_value(value).ok()),
    }
}

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    request: Activate,
) -> Result<Value, Error> {
    let stale = || json!({"state": "stale"});
    let Some(parent) = query(LOCK_PARENT)
        .bind(&request.parent)
        .bind(&request.lease)
        .bind(request.step)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(stale());
    };
    let Some(mut parent_pauses) = reasons(&parent)? else {
        return Ok(stale());
    };
    if parent_pauses.iter().any(|reason| reason == "user") {
        return Ok(stale());
    }
    let Some(child) = query(LOCK_CHILD)
        .bind(&request.child)
        .bind(&request.parent)
        .bind(request.step)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(stale());
    };
    let Some(attempt_number) = query_scalar::<_, i32>(LOCK_PLAN_ATTEMPT)
        .bind(&request.parent)
        .bind(&request.lease)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(stale());
    };
    let receipt = request.receipt(attempt_number);
    if parent.try_get::<Option<Value>, _>("receipt")?.as_ref() == Some(&receipt) {
        let live = query_scalar::<_, bool>(
            "SELECT lease_expires_at > clock_timestamp() FROM public.tasks WHERE id = $1::text::uuid",
        )
        .bind(&request.parent)
        .fetch_one(&mut **tx)
        .await?;
        return Ok(json!({"state": if live { "replayed" } else { "stale" }}));
    }
    let phase: String = child.try_get("phase")?;
    let Some(mut child_pauses) = reasons(&child)? else {
        return Ok(stale());
    };
    if parent.try_get::<i32, _>("revision")? != request.parent_revision
        || parent.try_get::<bool, _>("paused")?
        || child.try_get::<i32, _>("revision")? != request.child_revision
        || !matches!(phase.as_str(), "PLAN" | "DISPATCH")
        || child.try_get::<bool, _>("leased")?
        || child.try_get::<bool, _>("cancel_requested")?
        || !child.try_get::<bool, _>("paused")?
        || child_pauses.iter().any(|reason| reason == "user")
        || !child_pauses.iter().any(|reason| reason == "plan")
    {
        return Ok(stale());
    }
    if !parent_pauses.iter().any(|reason| reason == "plan") {
        parent_pauses.push("plan".into());
    }
    child_pauses.retain(|reason| reason != "plan");
    let now: DateTime<Utc> = std::time::SystemTime::now().into();
    let parent_timing = timing::transition(
        parent.try_get("timing")?, "PLAN", true, true, false, None, now,
    );
    let actor = request.actor.filter(|actor| *actor != 0);
    let written = query_scalar::<_, i32>(PARK_PARENT)
        .bind(&request.parent)
        .bind(&request.lease)
        .bind(json!(parent_pauses).to_string())
        .bind(receipt.to_string())
        .bind(parent_timing.map(|value| value.to_string()))
        .bind(actor)
        .fetch_optional(&mut **tx)
        .await?;
    if written.is_none() {
        return Ok(stale());
    }
    ChildTransition {
        id: &request.child,
        phase: "DISPATCH",
        context: request.context,
        pauses: child_pauses,
        row: &child,
        now,
        actor,
    }
    .apply(tx)
    .await?;
    crate::plan_leaf_execution::record_release(
        tx, &request.parent, &request.child, attempt_number, request.step,
    ).await?;
    Ok(json!({"state": "activated"}))
}

pub(super) struct ChildTransition<'a> {
    pub id: &'a str,
    pub phase: &'a str,
    pub context: Map<String, Value>,
    pub pauses: Vec<String>,
    pub row: &'a galaris_database::PgRow,
    pub now: DateTime<Utc>,
    pub actor: Option<i32>,
}

impl ChildTransition<'_> {
    pub(super) async fn apply(self, tx: &mut Transaction<'_, Postgres>) -> Result<(), Error> {
        let paused = !self.pauses.is_empty();
        let next = self
            .row
            .try_get::<Option<String>, _>("next")?
            .and_then(|value| value.parse().ok());
        let timing = timing::transition(
            self.row.try_get("timing")?, self.phase, false, paused, false, next, self.now,
        );
        let mut removed = Vec::new();
        let mut patch = Map::new();
        // Merge only the host's pre-rendered plan context and the exact hold
        // change. The child's admitted scope, messages and attachments are not rewritten.
        for (key, value) in self.context {
            if value.is_null() {
                removed.push(key);
            } else {
                patch.insert(key, value);
            }
        }
        if paused {
            patch.insert("pause_reasons".into(), json!(self.pauses));
        } else {
            removed.push("pause_reasons".into());
        }
        let mut patch = Value::Object(patch);
        sanitize_jsonb(&mut patch);
        let changed = query(WRITE_CHILD)
            .bind(self.id)
            .bind(paused)
            .bind(removed)
            .bind(patch.to_string())
            .bind(timing.map(|value| value.to_string()))
            .bind(self.actor)
            .bind(self.phase)
            .execute(&mut **tx)
            .await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Protocol("PLAN activation lost a locked child".into()));
        }
        Ok(())
    }
}
