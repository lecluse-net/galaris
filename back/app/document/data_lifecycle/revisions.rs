use std::time::Duration;

use axum::http::StatusCode;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::core::http::ApiError;

pub(in crate::app::document) async fn stage(
    db: &mut PgConnection,
    document: Uuid,
    revision: i32,
    author: Option<i32>,
) -> Result<(), sqlx::Error> {
    stage_attributed(db, document, revision, author, None, None, false).await
}

pub(in crate::app::document) async fn stage_attributed(
    db: &mut PgConnection,
    document: Uuid,
    revision: i32,
    author: Option<i32>,
    agent: Option<i32>,
    work: Option<Uuid>,
    append: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO public.document_automation_jobs
        (id,kind,idempotency_key,available_at,payload)
        VALUES($1,'document_revision','document_revision:' || $2::uuid,
           clock_timestamp()+interval '5 minutes',
           jsonb_build_object('document_id',$2::uuid,'revision',$3::integer,'author_user_id',$4::integer,
             'author_agent_id',$5::integer,'work_id',$6::uuid,'document_append',$7::boolean))
        ON CONFLICT (idempotency_key) DO UPDATE SET status='pending',attempts=0,locked_at=NULL,last_error=NULL,
            available_at=EXCLUDED.available_at,payload=EXCLUDED.payload,updated_at=clock_timestamp()")
        .bind(Uuid::new_v4()).bind(document).bind(revision).bind(author).bind(agent).bind(work).bind(append).execute(db).await?;
    Ok(())
}

pub(super) async fn list(
    db: &mut PgConnection,
    document: Uuid,
    offset: i64,
    size: i64,
) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar("WITH entries AS (
        SELECT revision,
               replace(to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US+00:00'),
                       '.000000+00:00', '+00:00') AS created_at,
               author_user_id, author_agent_id, octet_length(content) AS size
        FROM public.document_revisions
        WHERE document_id=$1
     ), page AS (SELECT * FROM entries ORDER BY revision DESC LIMIT $2 OFFSET $3)
     SELECT jsonb_build_object(
         'total',(SELECT count(*) FROM entries),
         'items',COALESCE((SELECT jsonb_agg(to_jsonb(page) ORDER BY revision DESC) FROM page),'[]'::jsonb))")
        .bind(document).bind(size).bind(offset).fetch_one(db).await
}

// Python's DatasetRevision maps all revisions of a Data document, including
// older rows with no document_content_version marker or a null payload.
pub(super) async fn read(
    db: &mut PgConnection,
    document: Uuid,
    number: i32,
) -> Result<Option<String>, ApiError> {
    sqlx::query_scalar(
        "SELECT content FROM public.document_revisions WHERE document_id=$1 AND revision=$2",
    )
    .bind(document)
    .bind(number)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Dataset revision not found"))
}

const DUE: &str = "((j.status='pending' AND j.available_at <= clock_timestamp())
        OR (j.status='running' AND j.locked_at < clock_timestamp()-interval '10 minutes'))";

// Automatic goal filing has been retired. Claim and acknowledge old jobs
// atomically without interpreting their payload or touching user folders.
async fn drain_retired_filing(db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(sqlx::AssertSqlSafe(format!(
        "WITH retired AS (
            SELECT j.id FROM public.document_automation_jobs j
            WHERE j.kind='goal_folder_reconcile' AND {DUE}
            ORDER BY j.available_at,j.id LIMIT 50 FOR UPDATE SKIP LOCKED
         )
         UPDATE public.document_automation_jobs j
         SET status='success',attempts=j.attempts+1,locked_at=NULL,last_error=NULL,
             updated_at=clock_timestamp()
         FROM retired WHERE j.id=retired.id"
    )))
    .execute(db)
    .await?;
    Ok(result.rows_affected() != 0)
}

const REVISION_JOBS: &str = "FROM public.document_automation_jobs j
        JOIN public.documents d ON j.idempotency_key='document_revision:' || d.id
        WHERE j.kind='document_revision' AND (d.document_format='data'
          OR d.document_format='mindmap' AND d.provider_code='native' AND d.storage_kind='text'
             AND d.content_type='text' AND d.media_type='application/vnd.galaris.mindmap+json'
          OR d.document_format='text' AND d.provider_code='native' AND d.storage_kind='text'
             AND d.content_type='text' AND d.media_type='text/html' AND d.content_profile_version=1)";

async fn seal_next(pool: &PgPool) -> Result<bool, sqlx::Error> {
    // Both saving and sealing acquire the Document's row before the timer.
    // Claim and content insert share one transaction: an interrupted worker
    // rolls both back, and the next worker can take the same durable timer.
    let mut tx = pool.begin().await?;
    let candidate = sqlx::query_as::<_, (Uuid, Uuid)>(sqlx::AssertSqlSafe(format!(
        "SELECT d.id,j.id
        {REVISION_JOBS} AND {DUE}
        ORDER BY j.available_at,j.id LIMIT 1 FOR UPDATE OF d SKIP LOCKED"
    )))
    .fetch_optional(&mut *tx)
    .await?;
    let Some((document, job)) = candidate else {
        let drained = drain_retired_filing(&mut tx).await?;
        tx.commit().await?;
        return Ok(drained);
    };
    let payload: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT j.payload
        FROM public.document_automation_jobs j WHERE j.id=$1 AND {DUE} FOR UPDATE"
    )))
    .bind(job)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(payload) = payload else {
        return Ok(false);
    };
    if let Some(revision) = payload["revision"]
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
    {
        let author_user = payload["author_user_id"]
            .as_i64()
            .and_then(|value| i32::try_from(value).ok());
        let author_agent = payload["author_agent_id"]
            .as_i64()
            .and_then(|value| i32::try_from(value).ok());
        let work = payload["work_id"]
            .as_str()
            .or_else(|| payload["task_id"].as_str())
            .and_then(|value| Uuid::parse_str(value).ok());
        sqlx::query("INSERT INTO public.document_revisions(id,document_id,revision,provider_code,
          resource_id,content,file_id,storage_kind,content_hash,document_content_version,
          content_type,media_type,content_profile_version,format_version,filename,title,metadata,temporal,author_user_id,
          author_agent_id,work_id,document_append)
          SELECT $1,d.id,d.revision,d.provider_code,d.resource_id,d.content,d.file_id,d.storage_kind,
            d.content_hash,true,d.content_type,d.media_type,d.content_profile_version,
            d.format_version,d.filename,d.title,CASE WHEN d.document_format IN ('text','mindmap') THEN d.metadata ELSE '{}'::jsonb END,
            d.temporal,
            (SELECT id FROM public.users WHERE id=$4),(SELECT id FROM public.agents WHERE id=$5),
            (SELECT id FROM public.work WHERE id=$6),$7
          FROM public.documents d WHERE d.id=$2 AND d.revision=$3 AND d.deleted_at IS NULL
            AND d.content_hash IS DISTINCT FROM (
                SELECT r.content_hash FROM public.document_revisions r WHERE r.document_id=d.id
                ORDER BY revision DESC LIMIT 1)
          ON CONFLICT (document_id,revision) DO NOTHING")
            .bind(Uuid::new_v4()).bind(document).bind(revision).bind(author_user)
            .bind(author_agent).bind(work).bind(payload["document_append"].as_bool().unwrap_or(false))
            .execute(&mut *tx).await?;
    } else {
        sqlx::query("UPDATE public.document_automation_jobs
            SET status='error',locked_at=NULL,last_error='Invalid document revision job payload',updated_at=clock_timestamp()
            WHERE id=$1").bind(job).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(true);
    }
    sqlx::query("UPDATE public.document_automation_jobs
        SET status='success',locked_at=NULL,last_error=NULL,attempts=attempts+1,updated_at=clock_timestamp()
        WHERE id=$1").bind(job).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut timer = crate::app::signals::REVISIONS.clock(Duration::from_secs(2));
    timer.tick().await;
    while !shutdown.is_cancelled() {
        match tokio::select! {
            _ = shutdown.cancelled() => return,
            result = seal_next(&pool) => result
        } {
            Ok(true) => continue,
            // New saves always postpone sealing by five minutes. Cap sleep
            // at that delay so edits need no additional database notification.
            Ok(false) => {
                timer.after(Duration::from_secs(300));
                timer.deadline(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT min(CASE WHEN status='pending' THEN available_at
                                     ELSE locked_at + interval '10 minutes' END)
                     FROM (
                       SELECT j.status,j.available_at,j.locked_at {REVISION_JOBS}
                       UNION ALL
                       SELECT status,available_at,locked_at FROM public.document_automation_jobs
                       WHERE kind='goal_folder_reconcile'
                     ) jobs WHERE status IN ('pending','running')"
                ))).fetch_one(&pool).await);
            }
            Err(error) => {
                timer.retry();
                tracing::warn!(
                    cause = %crate::core::dbadmin::DbAdminError::from(error),
                    "Document revision checkpoint failed"
                );
            }
        }
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = timer.tick() => {},
        }
    }
}

#[cfg(test)]
pub(crate) async fn drain_for_test(pool: &PgPool) {
    while seal_next(pool).await.unwrap() {}
}

#[cfg(test)]
#[path = "../tests/data_lifecycle/revisions/mod.rs"]
mod tests;
