//! Owner-scoped status needed by scheduling domains, without reading work content.

use std::collections::BTreeMap;

use serde_json::Value;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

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
