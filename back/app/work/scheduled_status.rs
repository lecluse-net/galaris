//! Owner-scoped status needed by scheduling domains, without reading work content.

use std::collections::BTreeMap;

use serde_json::Value;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

/// Composable with the Process worker's own eligibility query. A stale
/// notice can only request a check, never prove the activity is accepted.
pub(crate) const ACTIVITY_RUN_IDS: &str =
    "SELECT CASE WHEN pg_input_is_valid(data->>'process_run_id','uuid')
                 THEN (data->>'process_run_id')::uuid END
     FROM public.work WHERE id=ANY($3::uuid[]) AND data->'native_process_activity'='true'::jsonb";

/// The caller owns the Process node. The same assignment, requester and
/// attempt must remain valid while that node consumes the Work result.
pub(crate) async fn lock_process_activity(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    run: Uuid,
    node: Uuid,
    work: Uuid,
    agent: i32,
    requester: i32,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT w.status::text FROM public.process_node_attempts a
         JOIN public.work w ON w.id=a.work_id
         JOIN public.process_runs r ON r.id=$5 AND r.deleted_at IS NULL
         WHERE a.node_run_id=$1 AND a.work_id=$2 AND a.status='accepted'
           AND w.agent_id=$3 AND w.requester_user_id=$4 AND w.requester_agent_id=r.launcher_agent_id AND w.source_work_id IS NOT DISTINCT FROM r.work_id
           AND w.deleted_at IS NULL AND w.data->>'process_run_id'=$5::uuid::text
           AND w.data->>'process_node_run_id'=$1::uuid::text
           AND w.data->'native_process_activity'='true'
         FOR SHARE OF a,w",
    )
    .bind(node)
    .bind(work)
    .bind(agent)
    .bind(requester)
    .bind(run)
    .fetch_optional(&mut **tx)
    .await
}

#[derive(FromRow)]
pub(crate) struct Status {
    pub(crate) id: Uuid,
    pub(crate) phase: String,
    paused: bool,
    pause_reasons: Option<Value>,
    has_wait: bool,
    has_lease: bool,
}

impl Status {
    pub(crate) fn execution_state(&self) -> &'static str {
        let manual_hold = self
            .pause_reasons
            .as_ref()
            .and_then(Value::as_array)
            .is_some_and(|reasons| super::has_manual_hold(reasons));
        match self.phase.as_str() {
            "SUCCESS" => "done",
            "ERROR" | "CANCELLED" => "error",
            _ if self.paused && manual_hold => "paused",
            _ if self.paused || self.has_wait => "waiting",
            _ if self.has_lease => "running",
            _ => "queued",
        }
    }
}

pub(crate) async fn inspect(
    db: &mut PgConnection,
    agent: i32,
    ids: &[Uuid],
) -> Result<BTreeMap<Uuid, Status>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = sqlx::query_as::<_, Status>(
        "SELECT w.id,w.status::text AS phase,w.paused,
            w.data->'pause_reasons' AS pause_reasons,
            (COALESCE(jsonb_typeof(w.data->'awaiting_reply')='object',false)
             OR COALESCE(w.data->'pause_reasons' ?| ARRAY['clarify','plan'],false)
             OR EXISTS(SELECT FROM public.work child
                 WHERE child.parent_id=w.id AND child.deleted_at IS NULL
                   AND child.status::text NOT IN ('SUCCESS','ERROR','CANCELLED')
                   AND (jsonb_typeof(child.data->'awaiting_reply')='object'
                        OR child.data->'delegated'='true'::jsonb))) AS has_wait,
            w.lease_token IS NOT NULL AS has_lease
         FROM public.work w WHERE w.id=ANY($1) AND w.agent_id=$2 AND w.deleted_at IS NULL",
    )
    .bind(ids)
    .bind(agent)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|row| (row.id, row)).collect())
}
