//! Short-lived owner proofs for background consumers. None is a grant for
//! a later transaction. Always evaluate them against the caller's database.
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

/// Bind a media request to a non-deleted Work of the calling agent.
pub(crate) async fn lock_agent_source(
    db: &mut PgConnection,
    work: Uuid,
    agent: i32,
) -> Result<bool, sqlx::Error> {
    let source = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.work WHERE id=$1 AND agent_id=$2 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(work)
    .bind(agent)
    .fetch_optional(db)
    .await?;
    Ok(source.is_some())
}

/// Delegated media inherits the agent manager's language when the Work has
/// no explicit language. This can differ from the requester's language.
pub(crate) async fn agent_result_language(
    db: &mut PgConnection,
    agent: i32,
    work: Option<Uuid>,
) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT lower(coalesce(nullif(btrim(w.data->>'language'),''),u.language,'en'))
         FROM public.agents a JOIN public.users u ON u.id=a.user_id
         LEFT JOIN public.work w ON w.id=$2 WHERE a.id=$1",
    )
    .bind(agent)
    .bind(work)
    .fetch_one(db)
    .await
}

/// A global reviewer may still import a historical Work with no live
/// assignee. A restricted reviewer must keep the original manager link.
pub(crate) async fn lock_managed_revision(
    db: &mut PgConnection,
    id: Uuid,
    manager: Option<i32>,
) -> Result<Option<(String, i32)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT w.label, coalesce(nullif(w.revision,0),1) FROM public.work w
         WHERE w.id=$1 AND w.deleted_at IS NULL
           AND ($2::integer IS NULL OR EXISTS(
             SELECT FROM public.agents a WHERE a.id=w.agent_id AND a.user_id=$2
               AND a.deleted_at IS NULL FOR SHARE))
         FOR SHARE OF w",
    )
    .bind(id)
    .bind(manager)
    .fetch_optional(db)
    .await
}

/// Hydrate only the source execution. Lab applies its own redaction before
/// making a trace independently readable. No checkpoint is exported.
pub(crate) async fn lock_execution_evidence(
    db: &mut PgConnection,
    id: Uuid,
    manager: Option<i32>,
) -> Result<Option<Value>, sqlx::Error> {
    let Some(mut row) = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('label',w.label,'revision',w.revision,'objective',w.objective,
            'status',w.status,'language',w.data->>'language','driver',coalesce(a.agent_driver,''),
            'execution_result',w.execution_result,'agent',jsonb_build_object('first_name',a.first_name,
            'last_name',a.last_name,'code',a.code,'job_title',a.job_title,'personality',a.personality,
            'job_description',a.job_description))
         FROM public.work w LEFT JOIN LATERAL (
            SELECT user_id,agent_driver,first_name,last_name,code,job_title,personality,job_description
            FROM public.agents WHERE id=w.agent_id AND deleted_at IS NULL FOR SHARE
         ) a ON true
         WHERE w.id=$1 AND w.deleted_at IS NULL AND ($2::integer IS NULL OR a.user_id=$2)
         FOR SHARE OF w",
    )
    .bind(id)
    .bind(manager)
    .fetch_optional(&mut *db)
    .await? else {
        return Ok(None);
    };
    crate::app::work::result_content::hydrate(db, id, &mut row["execution_result"]).await?;
    Ok(Some(row))
}

/// Lab has already established the visible Work graph under the caller's
/// locks. Preserve chronological order across its related attempts.
pub(crate) async fn analysis_attempts(
    db: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'id',id,'work_uri','galaris://work/'||work_id,'attempt_number',attempt_number,
            'phase',phase,'status',status,'started_at',started_at,'finished_at',finished_at,
            'duration',CASE WHEN finished_at IS NOT NULL THEN greatest(0,extract(epoch FROM finished_at-started_at)) END,
            'retryable',retryable,'error',error,'cost',cost,'data',coalesce(data,'{}'))
         FROM public.work_attempts WHERE work_id=ANY($1) ORDER BY started_at,attempt_number,id",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

pub(crate) async fn lock_plan(
    db: &mut PgConnection,
    id: Uuid,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT plan FROM public.work WHERE id=$1 AND deleted_at IS NULL AND plan IS NOT NULL FOR SHARE",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// The review window is half-open and cannot include the review's own
/// objective. Return one extra candidate so the caller can detect truncation.
pub(crate) async fn review_sources(
    db: &mut PgConnection,
    agent: i32,
    goal: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    ids: Option<&[Uuid]>,
) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT w.id,w.status::text FROM public.work w
         CROSS JOIN LATERAL (SELECT coalesce(max(t.finished_at),w.updated_at,w.created_at) AS finished
             FROM public.work_attempts t WHERE t.work_id=w.id) f
         WHERE w.agent_id=$1 AND w.deleted_at IS NULL AND w.goal_id IS DISTINCT FROM $2
           AND w.status IN ('SUCCESS','ERROR') AND w.lease_token IS NULL AND ($5::uuid[] IS NULL OR w.id=ANY($5))
           AND f.finished>=$3 AND f.finished<$4 ORDER BY f.finished DESC,w.id LIMIT 13 FOR SHARE OF w",
    )
    .bind(agent)
    .bind(goal)
    .bind(start)
    .bind(end)
    .bind(ids)
    .fetch_all(db)
    .await
}

/// Absent source and present source with no individual requester differ.
pub(crate) async fn source_requester(
    db: &mut PgConnection,
    work: Uuid,
    agent: i32,
) -> Result<Option<Option<i32>>, sqlx::Error> {
    sqlx::query_scalar(include_str!("requester.sql"))
        .bind(work)
        .bind(agent)
        .fetch_optional(db)
        .await
}

pub(crate) async fn lineage_parents(
    db: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<(Uuid, Option<Uuid>, Option<Uuid>)>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT id,parent_id,source_work_id FROM public.work
         WHERE id=ANY($1) AND deleted_at IS NULL",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

pub(crate) async fn requested_mail_operations(
    db: &mut PgConnection, roots: &[Uuid], user: i32, global: bool,
) -> Result<Vec<(Uuid,Value)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT w.id,jsonb_build_object('kind','work','id',w.id,'label',w.label,
            'status',CASE WHEN w.paused THEN 'paused' ELSE lower(w.status::text) END,'created_at',w.created_at)
         FROM public.work w JOIN public.agents a ON w.agent_id=a.id
         WHERE w.id=ANY($1) AND w.requester_user_id=$2 AND (a.user_id=$2 OR $3)
         AND w.deleted_at IS NULL AND a.deleted_at IS NULL ORDER BY w.created_at DESC LIMIT 500")
        .bind(roots).bind(user).bind(global).fetch_all(db).await
}

/// A Mail receipt and its attachments are confined to the agent's own
/// requester. Hold both records until the caller has finished the operation.
pub(crate) async fn lock_mail_work_owner(
    db: &mut PgConnection,
    work: Uuid,
    agent: i32,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT w.requester_user_id FROM public.work w
         JOIN public.agents a ON a.id=w.agent_id AND w.requester_user_id=a.user_id
         WHERE w.id=$1 AND w.agent_id=$2 AND w.deleted_at IS NULL AND a.deleted_at IS NULL
         FOR SHARE OF w,a",
    )
    .bind(work)
    .bind(agent)
    .fetch_optional(db)
    .await
}

/// Mail has proved the exact receipt or room. A delegation to an agent
/// outside the viewer's scope ends that branch of the visible lineage.
pub(crate) async fn mail_operations(
    db: &mut PgConnection,
    roots: &[Uuid],
    agent: i32,
    owner: Option<i32>,
) -> Result<Vec<(Uuid, Value)>, sqlx::Error> {
    if roots.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "WITH RECURSIVE linked(id) AS (
           SELECT w.id FROM public.work w JOIN public.agents a ON a.id=w.agent_id
           WHERE w.id=ANY($1) AND w.agent_id=$2 AND w.deleted_at IS NULL
             AND a.deleted_at IS NULL AND ($3::integer IS NULL OR a.user_id=$3)
           UNION
           SELECT w.id FROM linked l JOIN public.work w ON w.parent_id=l.id
           JOIN public.agents a ON a.id=w.agent_id WHERE w.deleted_at IS NULL
             AND a.deleted_at IS NULL AND ($3::integer IS NULL OR a.user_id=$3))
         SELECT w.id,jsonb_build_object('kind','work','id',w.id,'label',w.label,
            'status',CASE WHEN w.paused THEN 'paused' ELSE lower(w.status::text) END,'created_at',w.created_at)
         FROM linked JOIN public.work w USING(id) ORDER BY w.created_at,w.id LIMIT 500",
    )
    .bind(roots)
    .bind(agent)
    .bind(owner)
    .fetch_all(db)
    .await
}

/// (Work, logical run, connection, agent). A parked approval surrenders the
/// active lease but retains the browser until its successor takes over.
type BrowserOwner = (Uuid, Uuid, i32, i32);

pub(crate) async fn active_browser_owners(
    pool: &PgPool,
    owners: &[BrowserOwner],
) -> Result<Vec<BrowserOwner>, sqlx::Error> {
    if owners.is_empty() {
        return Ok(Vec::new());
    }
    let mut work = Vec::with_capacity(owners.len());
    let mut runs = Vec::with_capacity(owners.len());
    let mut connections = Vec::with_capacity(owners.len());
    let mut agents = Vec::with_capacity(owners.len());
    for &(id, run, connection, agent) in owners {
        work.push(id);
        runs.push(run);
        connections.push(connection);
        agents.push(agent);
    }
    sqlx::query_as(
        "SELECT o.work,o.run,o.connection,o.agent
         FROM unnest($1::uuid[], $2::uuid[], $3::integer[], $4::integer[])
              AS o(work,run,connection,agent)
         JOIN public.work w ON w.id=o.work AND w.agent_id=o.agent
         JOIN public.connections c ON c.id=o.connection AND c.agent_id=w.agent_id AND c.active
         WHERE w.deleted_at IS NULL AND NOT w.cancel_requested
           AND w.status NOT IN ('SUCCESS','ERROR')
           AND (w.data#>>'{_agent_run_identity,request_run_id}'=o.run::text
             OR (w.status='DISPATCH' AND w.lease_token IS NULL
               AND NOT (w.data ? '_agent_run_identity')
               AND EXISTS(
                 SELECT FROM public.work_attempts p
                 WHERE p.work_id=w.id AND p.attempt_number=w.attempt_count
                   AND p.status='WAITING_APPROVAL' AND p.finished_at IS NOT NULL
                   AND w.data#>'{native_retry,previous_attempt}'=to_jsonb(p.id)
                   AND p.data#>>'{agent_run,request_run_id}'=o.run::text)))",
    )
    .bind(&work)
    .bind(&runs)
    .bind(&connections)
    .bind(&agents)
    .fetch_all(pool)
    .await
}
