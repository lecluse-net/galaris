//! Agent-facing Goal and Goal cycle resources. Scope is resolved and held in
//! the caller's transaction, including during receipt revalidation.
use super::read;
use crate::app::{
    harness::contracts::InferenceError, services::native_capabilities::local_management_scope,
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
type Result<T> = std::result::Result<T, InferenceError>;

fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

/// None denotes explicit global delegation. A missing, ambiguous or disabled
/// connection never removes the caller's own read access or extends it.
async fn owners(tx: &mut Tx<'_>, agent: i32) -> Result<Option<Vec<i32>>> {
    sqlx::query(
        "SELECT a.id FROM public.agents a
         JOIN public.users u ON u.id=a.user_id AND u.is_active AND NOT u.invitation_pending
         WHERE a.id=$1 AND a.deleted_at IS NULL FOR SHARE OF a,u",
    )
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    .ok_or(InferenceError::Forbidden)?;
    let connections: Vec<i32> = sqlx::query_scalar(
        "SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.active AND s.code='goal' LIMIT 2 FOR SHARE OF c,s",
    )
    .bind(agent)
    .fetch_all(&mut **tx)
    .await
    .map_err(storage)?;
    let [connection] = connections.as_slice() else {
        return Ok(Some(vec![agent]));
    };
    match local_management_scope(tx, *connection).await?.as_deref() {
        Some("all") => Ok(None),
        Some("team") => {
            // Lock both ends of each membership, including the shared group.
            let mut ids: Vec<i32> = sqlx::query_scalar(
                "SELECT peer.agent_id FROM public.agent_teams mine
                 JOIN public.agent_groups team ON team.id=mine.team_id AND team.deleted_at IS NULL
                 JOIN public.agent_teams peer ON peer.team_id=team.id
                 JOIN public.agents a ON a.id=peer.agent_id AND a.deleted_at IS NULL
                 WHERE mine.agent_id=$1 ORDER BY team.id,a.id
                 FOR SHARE OF team,mine,peer,a",
            )
            .bind(agent)
            .fetch_all(&mut **tx)
            .await
            .map_err(storage)?;
            ids.push(agent);
            ids.sort_unstable();
            ids.dedup();
            Ok(Some(ids))
        }
        _ => Ok(Some(vec![agent])),
    }
}

pub(crate) async fn fetch(
    tx: &mut Tx<'_>,
    agent: i32,
    kind: &str,
    id: Uuid,
    turn: Option<Uuid>,
) -> Result<Value> {
    let scope = owners(tx, agent).await?;
    match kind {
        "goal" => goal(tx, scope.as_deref(), agent, id, turn).await,
        "goal_cycle" => cycles(tx, scope.as_deref(), None, Some(id), false, 0, 1)
            .await?
            .pop()
            .ok_or(InferenceError::Forbidden),
        _ => Err(InferenceError::Forbidden),
    }
}

pub(crate) async fn list(
    tx: &mut Tx<'_>,
    agent: i32,
    goal: Option<Uuid>,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>> {
    let scope = owners(tx, agent).await?;
    if let Some(goal) = goal {
        return cycles(tx, scope.as_deref(), Some(goal), None, false, offset, limit).await;
    }
    // This directory has no human category scope. Order visible branches by
    // title and keep children next to their parent before applying pagination.
    sqlx::query_scalar(
        "WITH RECURSIVE visible AS (
            SELECT g.id,g.parent_goal_id,row_number() OVER (ORDER BY lower(g.title),g.id) AS position
            FROM public.goals g
            JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
            JOIN public.documents d ON d.id=g.tracking_document_id AND d.owner_agent_id=g.agent_id
                AND d.deletion_protected AND d.deleted_at IS NULL AND d.content IS NOT NULL AND d.media_type='text/html'
            WHERE g.deleted_at IS NULL AND ($1::int[] IS NULL OR
                (g.agent_id=ANY($1) AND (g.referrer_agent_id IS NULL OR g.referrer_agent_id=ANY($1))))
         ), tree AS (
            SELECT v.id,ARRAY[v.position] AS path FROM visible v
            WHERE NOT EXISTS (SELECT FROM visible parent WHERE parent.id=v.parent_goal_id)
            UNION ALL
            SELECT c.id,t.path||c.position FROM visible c JOIN tree t ON t.id=c.parent_goal_id
         )
         SELECT jsonb_build_object('id',g.id,'title',g.title) FROM visible v
         LEFT JOIN tree t ON t.id=v.id
         JOIN public.goals g ON g.id=v.id AND g.deleted_at IS NULL
         JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
         JOIN public.documents d ON d.id=g.tracking_document_id AND d.owner_agent_id=g.agent_id
            AND d.deletion_protected AND d.deleted_at IS NULL AND d.content IS NOT NULL AND d.media_type='text/html'
         WHERE ($1::int[] IS NULL OR (g.agent_id=ANY($1) AND (g.referrer_agent_id IS NULL OR g.referrer_agent_id=ANY($1))))
         ORDER BY t.path NULLS LAST,v.id OFFSET $2 LIMIT $3 FOR SHARE OF g,a,d",
    )
    .bind(scope.as_deref()).bind(offset.max(0)).bind(limit.clamp(1,501))
    .fetch_all(&mut **tx).await.map_err(storage)
}

pub(crate) async fn recent_cycles(
    tx: &mut Tx<'_>,
    agent: i32,
    goal: Uuid,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>> {
    let scope = owners(tx, agent).await?;
    cycles(tx, scope.as_deref(), Some(goal), None, true, offset, limit).await
}

async fn goal(
    tx: &mut Tx<'_>,
    scope: Option<&[i32]>,
    agent: i32,
    id: Uuid,
    turn: Option<Uuid>,
) -> Result<Value> {
    // When the schedule is open, next_cycle_at may be the current instant.
    // Anchor that calculation to the physical model call for receipt replay.
    // Every access still rechecks the live account, owner and tracking file.
    let (service, reference, parent_visible): (Option<String>,chrono::DateTime<chrono::Utc>,bool) = sqlx::query_as(
        "SELECT s.code,coalesce((SELECT started_at FROM public.llm_calls
              WHERE id=$3 AND agent_id=$4),statement_timestamp()),
            g.parent_goal_id IS NULL OR EXISTS(
                SELECT FROM public.goals p WHERE p.id=g.parent_goal_id AND p.deleted_at IS NULL
                    AND ($2::int[] IS NULL OR p.agent_id=ANY($2)) FOR SHARE OF p)
         FROM public.goals g
         JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
         JOIN public.documents d ON d.id=g.tracking_document_id AND d.owner_agent_id=g.agent_id
            AND d.deletion_protected AND d.deleted_at IS NULL AND d.content IS NOT NULL AND d.media_type='text/html'
         LEFT JOIN public.connections c ON c.id=g.referrer_connection_id
         LEFT JOIN public.services s ON s.id=c.service_id
         WHERE g.id=$1 AND g.deleted_at IS NULL AND ($2::int[] IS NULL OR g.agent_id=ANY($2))
         FOR SHARE OF g,a,d",
    )
    .bind(id).bind(scope).bind(turn).bind(agent)
    .fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
    let mut row = read::details_at(tx, &[id], -1, true, Some(reference))
        .await
        .map_err(storage)?
        .pop()
        .ok_or(InferenceError::Forbidden)?;
    let obj = row.as_object_mut().ok_or(InferenceError::Storage)?;
    obj.remove("manual_run_requested_at");
    obj.remove("category_id");
    if !parent_visible {
        obj.remove("parent_goal_id");
        obj.remove("parent_title");
    }
    if let Some(Value::Object(reference)) = obj.get_mut("referrer")
        && reference
            .remove("connection_id")
            .is_some_and(|value| !value.is_null())
    {
        reference.insert("service_code".into(), json!(service));
    }
    obj.insert("resource_uri".into(), json!(format!("galaris://goal/{id}")));
    Ok(row)
}

async fn cycles(
    tx: &mut Tx<'_>,
    scope: Option<&[i32]>,
    goal: Option<Uuid>,
    cycle: Option<Uuid>,
    recent: bool,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>> {
    // Resolve the parent under lock even for empty cycle directories.
    let parent: Uuid = sqlx::query_scalar(
        "SELECT g.id FROM public.goals g JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
         WHERE g.id=coalesce($1::uuid,(SELECT goal_id FROM public.goal_cycles WHERE id=$2))
           AND g.deleted_at IS NULL AND ($3::int[] IS NULL OR g.agent_id=ANY($3))
         FOR SHARE OF g,a",
    )
    .bind(goal).bind(cycle).bind(scope)
    .fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
    sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'id',c.id,'memory_item_id',c.memory_item_id,'goal_id',c.goal_id,'sequence',c.sequence,
            'trigger_kind',c.trigger_kind,'source_cycle_id',c.source_cycle_id,'work_id',c.work_id,
            'process_run_reference',c.process_run_reference,'process_run_engine',c.process_run_engine,
            'process_finished_at',c.process_finished_at,'work_label',w.label,'work_status',w.status,
            'work_cost',CASE WHEN c.work_finished_at IS NULL THEN coalesce(w.cost,c.work_cost,0)
                             ELSE coalesce(c.work_cost,0) END,
            'status',c.status,'verdict',c.verdict,'reason',c.reason,'progress_changed',c.progress_changed,
            'progress_summary',c.progress_summary,'evidence',c.evidence,'work_finished_at',c.work_finished_at,
            'judge_cost',c.judge_cost,'judge_llm_id',c.judge_llm_id,'judge_attempt_count',c.judge_attempt_count,
            'judge_started_at',c.judge_started_at,'judge_finished_at',c.judge_finished_at,
            'error',c.error,'created_at',c.created_at,'updated_at',c.updated_at,
            'resource_uri','galaris://goal_cycle/'||c.id::text)
         FROM public.goal_cycles c LEFT JOIN public.work w ON w.id=c.work_id AND w.deleted_at IS NULL
         WHERE c.goal_id=$1 AND ($2::uuid IS NULL OR c.id=$2)
         ORDER BY CASE WHEN $3 THEN c.created_at END DESC,
                  CASE WHEN NOT $3 THEN c.sequence END,c.id DESC
         OFFSET $4 LIMIT $5 FOR SHARE OF c",
    )
    .bind(parent).bind(cycle).bind(recent).bind(offset.max(0)).bind(limit.clamp(1,501))
    .fetch_all(&mut **tx).await.map_err(storage)
}
