//! Agent-facing Goal and Goal cycle resources. Scope is resolved and held in
//! the caller's transaction, including during receipt revalidation.
use super::read;
use crate::app::{
    inference::contracts::InferenceError, services::native_capabilities::resource_owners,
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
type Result<T> = std::result::Result<T, InferenceError>;

fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

/// The console browser resolves its authorized agent set in this same
/// transaction. Its file descriptors have a smaller schema than MCP reads.
pub(crate) async fn browse(
    tx: &mut Tx<'_>,
    scope: Option<&[i32]>,
    cycle: bool,
    id: Option<&str>,
    query: &str,
    offset: usize,
    limit: usize,
) -> std::result::Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(if cycle { CYCLE } else { GOAL })
        .bind(scope)
        .bind(id)
        .bind(query)
        .bind(i64::try_from(offset).unwrap_or(i64::MAX))
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(&mut **tx)
        .await
}

const GOAL: &str = "
 SELECT jsonb_build_object('id',g.id,'title',g.title,'revision',g.revision,'status',g.status,
    'agent_id',g.agent_id,'created_at',g.created_at,'updated_at',g.updated_at,'resource_uri','galaris://goal/'||g.id)
 || CASE WHEN $2::text IS NULL THEN '{}'::jsonb ELSE
    jsonb_build_object('description',g.description,'tracking_document_id',g.tracking_document_id,
        'tracking_content',d.content,'content_media_type','text/html','content_profile','rich-text',
        'content_profile_version',1,'cycle_delay_seconds',g.cycle_delay_seconds,
        'parent_goal_id',g.parent_goal_id,'next_cycle_at',g.next_cycle_at,'completed_at',g.completed_at,
        'last_error',g.last_error,'pause_reason',g.pause_reason,'schedule_enabled',g.schedule_enabled,
        'schedule',g.schedule,'recurrence',g.recurrence,'process_definition_id',g.process_definition_id)
    END
 FROM public.goals g LEFT JOIN public.documents d ON d.id=g.tracking_document_id
    AND d.owner_agent_id=g.agent_id AND d.deleted_at IS NULL AND d.deletion_protected AND d.media_type='text/html'
 WHERE g.deleted_at IS NULL AND ($1::integer[] IS NULL OR g.agent_id=ANY($1)) AND ($2::text IS NULL OR g.id=$2::text::uuid)
    AND ($3='' OR strpos(lower(g.title),lower($3))>0 OR strpos(lower(g.description),lower($3))>0
       OR strpos(g.id::text,lower($3))>0)
 ORDER BY g.updated_at DESC,g.created_at DESC,g.id DESC OFFSET $4 LIMIT $5";

const CYCLE: &str = "
 SELECT jsonb_build_object('id',c.id,'goal_id',c.goal_id,'sequence',c.sequence,'status',c.status,
    'label',lpad(c.sequence::text,greatest(4,length(c.sequence::text)),'0'),
    'work_id',c.work_id,'trigger_kind',c.trigger_kind,'verdict',c.verdict,'reason',c.reason,
    'progress_changed',c.progress_changed,'progress_summary',c.progress_summary,
    'evidence',c.evidence,'work_finished_at',c.work_finished_at,'work_cost',c.work_cost,
    'judge_cost',c.judge_cost,'created_at',c.created_at,'updated_at',c.updated_at,
    'judge_finished_at',c.judge_finished_at,'resource_uri','galaris://goal_cycle/'||c.id)
 FROM public.goal_cycles c JOIN public.goals g ON g.id=c.goal_id
 WHERE g.deleted_at IS NULL AND ($1::integer[] IS NULL OR g.agent_id=ANY($1)) AND c.id=$2::text::uuid AND $3='' OFFSET $4 LIMIT $5";

pub(crate) async fn fetch(
    tx: &mut Tx<'_>,
    agent: i32,
    kind: &str,
    id: Uuid,
    turn: Option<Uuid>,
) -> Result<Value> {
    let scope = resource_owners(tx, agent, "goal").await?;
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
    let scope = resource_owners(tx, agent, "goal").await?;
    if let Some(goal) = goal {
        return cycles(tx, scope.as_deref(), Some(goal), None, false, offset, limit).await;
    }
    goals(tx, scope.as_deref(), None, offset, limit).await
}

/// Search returns only descriptive fields. The tracking document can match
/// a term but its content is available only through the exact read path.
pub(crate) async fn matching(
    tx: &mut Tx<'_>,
    agent: i32,
    cycles: bool,
    goal: Option<Uuid>,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>> {
    let scope = resource_owners(tx, agent, "goal").await?;
    if !cycles {
        if goal.is_some() {
            return Err(InferenceError::Forbidden);
        }
        return goals(tx, scope.as_deref(), Some(query), offset, limit).await;
    }

    if let Some(id) = goal {
        lock_parent(tx, scope.as_deref(), Some(id), None).await?;
    }
    let query = query.trim();
    let sequence = if query.bytes().all(|b| b.is_ascii_digit()) {
        query.parse::<i32>().ok()
    } else {
        None
    };
    sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'id',c.id,'sequence',c.sequence,'goal_id',g.id,'goal_title',g.title,'status',c.status,
            'work_id',c.work_id,'work_label',w.label,'reason',c.reason,'progress_summary',c.progress_summary,
            'updated_at',c.updated_at,'resource_uri','galaris://goal_cycle/'||c.id::text)
         FROM public.goal_cycles c
         JOIN public.goals g ON g.id=c.goal_id AND g.deleted_at IS NULL
         JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
         LEFT JOIN public.work w ON w.id=c.work_id AND w.deleted_at IS NULL
         WHERE ($1::int[] IS NULL OR g.agent_id=ANY($1))
           AND ($2::uuid IS NULL OR g.id=$2)
           AND (c.sequence=$3 OR strpos(lower(g.title),lower($4))>0
                OR strpos(lower(c.reason),lower($4))>0 OR strpos(lower(c.progress_summary),lower($4))>0
                OR strpos(lower(w.label),lower($4))>0 OR strpos(c.id::text,lower($4))>0)
         ORDER BY c.created_at DESC,c.id DESC OFFSET $5 LIMIT $6 FOR SHARE OF g,a,c",
    )
    .bind(scope).bind(goal).bind(sequence).bind(query)
    .bind(offset.max(0)).bind(limit.max(0))
    .fetch_all(&mut **tx).await.map_err(storage)
}

async fn goals(
    tx: &mut Tx<'_>,
    scope: Option<&[i32]>,
    query: Option<&str>,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>> {
    let terms = query.map(|text| text.split_whitespace().collect::<Vec<_>>());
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
         SELECT jsonb_build_object('id',g.id,'title',g.title) ||
            CASE WHEN $4::text[] IS NULL THEN '{}'::jsonb ELSE jsonb_build_object(
                'description',g.description,'revision',g.revision,'agent_id',g.agent_id,'status',g.status,
                'updated_at',g.updated_at,'resource_uri','galaris://goal/'||g.id::text) END
         FROM visible v
         LEFT JOIN tree t ON t.id=v.id
         JOIN public.goals g ON g.id=v.id AND g.deleted_at IS NULL
         JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
         LEFT JOIN public.agents r ON r.id=g.referrer_agent_id AND r.deleted_at IS NULL
         JOIN public.documents d ON d.id=g.tracking_document_id AND d.owner_agent_id=g.agent_id
            AND d.deletion_protected AND d.deleted_at IS NULL AND d.content IS NOT NULL AND d.media_type='text/html'
         WHERE ($1::int[] IS NULL OR (g.agent_id=ANY($1) AND (g.referrer_agent_id IS NULL OR g.referrer_agent_id=ANY($1))))
           AND NOT EXISTS (
               SELECT FROM unnest($4::text[]) term WHERE NOT EXISTS (
                   SELECT FROM unnest(ARRAY[g.title,g.description,d.title,d.search_text,
                       a.first_name,a.last_name,a.code,a.job_title,g.referrer_display_name,
                       g.referrer_platform,r.first_name,r.last_name,r.code,r.job_title]::text[]) field
                   WHERE strpos(lower(field),lower(term))>0
               )
           )
         ORDER BY t.path NULLS LAST,v.id OFFSET $2 LIMIT $3 FOR SHARE OF g,a,d",
    )
    .bind(scope).bind(offset.max(0)).bind(limit.max(0)).bind(terms)
    .fetch_all(&mut **tx).await.map_err(storage)
}

pub(crate) async fn recent_cycles(
    tx: &mut Tx<'_>,
    agent: i32,
    goal: Uuid,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>> {
    let scope = resource_owners(tx, agent, "goal").await?;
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
    let (reference, parent_visible): (chrono::DateTime<chrono::Utc>, bool) = sqlx::query_as(
        "SELECT coalesce((SELECT started_at FROM public.llm_calls
              WHERE id=$3 AND agent_id=$4),statement_timestamp()),
            g.parent_goal_id IS NULL OR EXISTS(
                SELECT FROM public.goals p WHERE p.id=g.parent_goal_id AND p.deleted_at IS NULL
                    AND ($2::int[] IS NULL OR p.agent_id=ANY($2)) FOR SHARE OF p)
         FROM public.goals g
         JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
         JOIN public.documents d ON d.id=g.tracking_document_id AND d.owner_agent_id=g.agent_id
            AND d.deletion_protected AND d.deleted_at IS NULL AND d.content IS NOT NULL AND d.media_type='text/html'
         WHERE g.id=$1 AND g.deleted_at IS NULL AND ($2::int[] IS NULL OR g.agent_id=ANY($2))
         FOR SHARE OF g,a,d",
    )
    .bind(id).bind(scope).bind(turn).bind(agent)
    .fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
    let mut row = read::details_at(tx, &[id], -1, true, Some(reference), read::View::Resource)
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
    obj.insert("resource_uri".into(), json!(format!("galaris://goal/{id}")));
    Ok(row)
}

pub(crate) async fn authorize_parent(
    tx: &mut Tx<'_>, agent: i32, id: Uuid,
) -> Result<()> {
    let scope = resource_owners(tx, agent, "goal").await?;
    lock_parent(tx, scope.as_deref(), Some(id), None).await.map(drop)
}

pub(crate) async fn authorize_observation(
    tx: &mut Tx<'_>, agent: i32, goals: &[Uuid], cycles: &[Uuid], directory: bool, parent: Option<Uuid>,
) -> Result<()> {
    let scope = resource_owners(tx, agent, "goal").await?;
    if !goals.is_empty() {
        let visible = sqlx::query_scalar::<_, Uuid>(
            "SELECT g.id FROM public.goals g
             JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
             JOIN public.documents d ON d.id=g.tracking_document_id AND d.owner_agent_id=g.agent_id
                AND d.deletion_protected AND d.deleted_at IS NULL AND d.content IS NOT NULL AND d.media_type='text/html'
             WHERE g.deleted_at IS NULL AND g.id=ANY($1)
               AND ($2::int[] IS NULL OR (g.agent_id=ANY($2)
                 AND (NOT $3 OR g.referrer_agent_id IS NULL OR g.referrer_agent_id=ANY($2))))
             ORDER BY g.id FOR SHARE OF g,a,d"
        ).bind(goals).bind(scope.as_deref()).bind(directory)
         .fetch_all(&mut **tx).await.map_err(storage)?;
        if visible.len() != goals.len() { return Err(InferenceError::Forbidden); }
    }
    if !cycles.is_empty() {
        let visible = sqlx::query_scalar::<_, Uuid>(
            "SELECT c.id FROM public.goal_cycles c
             JOIN public.goals g ON g.id=c.goal_id AND g.deleted_at IS NULL
             JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
             WHERE c.id=ANY($1) AND ($2::int[] IS NULL OR g.agent_id=ANY($2))
               AND ($3::uuid IS NULL OR c.goal_id=$3)
             ORDER BY c.id FOR SHARE OF g,a,c"
        ).bind(cycles).bind(scope).bind(parent).fetch_all(&mut **tx).await.map_err(storage)?;
        if visible.len() != cycles.len() { return Err(InferenceError::Forbidden); }
    }
    Ok(())
}

async fn lock_parent(
    tx: &mut Tx<'_>,
    scope: Option<&[i32]>,
    goal: Option<Uuid>,
    cycle: Option<Uuid>,
) -> Result<Uuid> {
    // Resolve the parent under lock even for empty cycle directories.
    sqlx::query_scalar(
        "SELECT g.id FROM public.goals g JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
         WHERE g.id=coalesce($1::uuid,(SELECT goal_id FROM public.goal_cycles WHERE id=$2))
           AND g.deleted_at IS NULL AND ($3::int[] IS NULL OR g.agent_id=ANY($3))
         FOR SHARE OF g,a",
    )
    .bind(goal).bind(cycle).bind(scope)
    .fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(InferenceError::Forbidden)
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
    let parent = lock_parent(tx, scope, goal, cycle).await?;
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
    .bind(parent).bind(cycle).bind(recent).bind(offset.max(0)).bind(limit.max(0))
    .fetch_all(&mut **tx).await.map_err(storage)
}
