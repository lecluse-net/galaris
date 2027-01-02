//! Owner-scoped status needed by scheduling domains, without reading work content.

use std::collections::BTreeMap;

use serde_json::Value;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

/// Resolve a notice and the current assignment under Work's own locks.
pub(crate) fn subscribe_process_links() {
    crate::app::process::capabilities::PROTECTED_WORK.subscribe(|(db, ids)| Box::pin(async move {
        // Trace only the connected components of candidate work items.
        sqlx::query_scalar("WITH RECURSIVE related(root,id,parent_id,source_work_id,status) AS (
            SELECT id,id,parent_id,source_work_id,status FROM public.work
            WHERE id=ANY($1) AND deleted_at IS NULL
            UNION
            SELECT p.root,w.id,w.parent_id,w.source_work_id,w.status
            FROM public.work w JOIN related p ON w.id IN (p.parent_id,p.source_work_id)
                OR w.parent_id=p.id OR w.source_work_id=p.id
            WHERE w.deleted_at IS NULL
        ) SELECT DISTINCT root FROM related WHERE status NOT IN ('SUCCESS','ERROR')")
            .bind(ids).fetch_all(db).await
    })).expect("unique Work retention responder");
    use crate::app::process::capabilities::work::{
        ACTIVITY_RUNS, ASSIGNMENT, RESPONDENT, REMINDER,
    };
    ASSIGNMENT.subscribe(|(tx, work, agent)| Box::pin(async move {
        sqlx::query_as("SELECT requester_agent_id AS launcher,source_work_id AS source,
            data->>'process_run_id' AS run,data->>'process_node_run_id' AS node,
            data#>'{input_request,key}' AS question, requester_user_id AS requester,
            coalesce(data->'native_process_activity'='true',false) AS native
            FROM public.work WHERE id=$1 AND agent_id=$2 AND status='EXEC' AND execution_result IS NULL
              AND ai AND NOT paused AND NOT cancel_requested AND parent_id IS NULL
              AND requester_agent_id IS NOT NULL AND data->>'process_run_id' IS NOT NULL
              AND data->>'process_node_run_id' IS NOT NULL FOR SHARE")
            .bind(work).bind(agent).fetch_optional(&mut **tx).await
    })).expect("unique activity assignment responder");
    RESPONDENT.subscribe(|(tx, work, run, node, user, pending)| Box::pin(async move {
        // Reading an existing receipt must not wait on the running worker.
        let select = "SELECT agent_id FROM public.work WHERE id=$1 AND requester_user_id=$2
            AND data->'native_process_activity'='true' AND data->>'process_run_id'=$3::uuid::text
            AND data->>'process_node_run_id'=$4::uuid::text AND deleted_at IS NULL AND NOT cancel_requested";
        if let Some(question) = pending {
            let sql = format!("{select} AND data#>'{{input_request,key}}'=to_jsonb($5::uuid) FOR UPDATE");
            sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str())).bind(work).bind(user).bind(run).bind(node)
                .bind(question).fetch_optional(&mut **tx).await
        } else {
            sqlx::query_scalar(select).bind(work).bind(user).bind(run).bind(node).fetch_optional(&mut **tx).await
        }
    })).expect("unique activity respondent responder");
    REMINDER.subscribe(|(tx, work, question, agent, user)| Box::pin(async move {
        Ok(sqlx::query("SELECT id FROM public.work WHERE id=$1 AND agent_id=$3 AND requester_user_id=$4
            AND data#>'{input_request,key}'=to_jsonb($2::uuid) AND data->'native_process_activity'='true'
            AND status='DISPATCH' AND paused AND NOT cancel_requested AND deleted_at IS NULL FOR SHARE")
            .bind(work).bind(question).bind(agent).bind(user).fetch_optional(&mut **tx).await?.is_some())
    })).expect("unique activity reminder responder");
    crate::app::process::capabilities::WAITING_WORK.subscribe(|(db, ids, answered)| Box::pin(async move {
        sqlx::query_scalar("SELECT id FROM public.work WHERE id=ANY($1) AND deleted_at IS NULL
            AND status NOT IN ('SUCCESS','ERROR') AND (status<>'DISPATCH' OR id<>ALL($2))")
            .bind(ids).bind(answered).fetch_all(db).await
    })).expect("unique pending activity responder");
    ACTIVITY_RUNS.subscribe(|(pool, ids)| Box::pin(async move {
        sqlx::query_scalar(
            "SELECT (data->>'process_run_id')::uuid FROM public.work
             WHERE id=ANY($1::uuid[]) AND data->'native_process_activity'='true'::jsonb
               AND pg_input_is_valid(data->>'process_run_id','uuid')"
        ).bind(ids).fetch_all(pool).await
    })).expect("unique activity run responder");
}

pub(crate) async fn room_links(
    db: &mut PgConnection, room: Uuid, anchor: Uuid, tree: &str,
) -> Result<crate::app::process::capabilities::work::RoomLinks, sqlx::Error> {
    let sql = format!("{tree} SELECT ARRAY(SELECT id FROM rounds), ARRAY(SELECT id FROM tree)");
    let (rounds, works) = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(room).bind(anchor).fetch_one(db).await?;
    Ok(crate::app::process::capabilities::work::RoomLinks { rounds, works })
}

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
