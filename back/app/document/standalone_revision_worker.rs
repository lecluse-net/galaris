//! Durable Text checkpoints shared with the existing Document revision queue.

use std::time::Duration;

use galaris_database::{Acquire, Error, PgConnection, PgPool, Row, query};
use galaris_storage::legacy_read::native_resource_id;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::oneshot;

// Keep the same source-before-job order as Python seal_revision and autosave.
// The worker changes neither live content nor privileges.
const READY: &str = "j.kind='document_revision' AND j.available_at<=now() AND (
    j.status='pending' OR (j.status='running' AND j.locked_at<now()-interval '10 minutes')
)";

#[derive(Deserialize)]
struct Pending {
    document_id: String,
    revision: i32,
    author_agent_id: Option<i32>,
    author_user_id: Option<i32>,
    task_id: Option<String>,
    document_append: bool,
}

pub(super) async fn stage(
    db: &mut PgConnection,
    document: &str,
    revision: i32,
    author_user: i32,
) -> Result<(), Error> {
    query(
        "INSERT INTO public.document_automation_jobs(id,kind,idempotency_key,status,available_at,payload)
         VALUES(gen_random_uuid(),'document_revision','document_revision:'||$1,'pending',
                clock_timestamp()+interval '5 minutes',
                jsonb_build_object('document_id',$1::text,'revision',$2::int,
                     'author_agent_id',NULL,'author_user_id',$3::int,'task_id',NULL,'document_append',false))
         ON CONFLICT(idempotency_key) DO UPDATE SET status='pending',attempts=0,locked_at=NULL,
                last_error=NULL,available_at=excluded.available_at,payload=excluded.payload,updated_at=now()",
    )
    .bind(document)
    .bind(revision)
    .bind(author_user)
    .execute(db)
    .await?;
    Ok(())
}

pub async fn run(pool: PgPool, mut stop: oneshot::Receiver<()>) {
    loop {
        // The entire seal is transactional. Dropping an in-flight future on
        // shutdown rolls it back, leaving the same job for the next process.
        let progress = tokio::select! {
            _ = &mut stop => return,
            progress = seal_one(&pool) => progress,
        };
        match progress {
            Ok(true) => continue,
            Ok(false) => {}
            Err(_) => eprintln!("Document Text revision worker could not seal a pending job"),
        }
        tokio::select! {
            _ = &mut stop => return,
            _ = tokio::time::sleep(Duration::from_secs(2)) => {},
        }
    }
}

async fn seal_one(pool: &PgPool) -> Result<bool, Error> {
    let mut tx = pool.begin().await?;
    let Some(document) = query(&format!(
        "SELECT d.id::text,d.revision,d.content_hash,d.deleted_at IS NOT NULL AS deleted
        FROM public.documents d JOIN public.document_automation_jobs j
         ON j.idempotency_key='document_revision:'||d.id::text
        WHERE {READY} AND d.document_format='text' AND d.provider_code='native'
            AND d.storage_kind='text' AND d.content_type='text' AND d.media_type='text/html'
            AND d.content IS NOT NULL AND d.file_id IS NULL
            AND d.format_version=1 AND d.content_profile_version=1 AND NOT d.deletion_protected
        ORDER BY j.available_at,j.id LIMIT 1 FOR NO KEY UPDATE OF d SKIP LOCKED"
    ))
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(false);
    };
    let id: String = document.try_get("id")?;
    let Some(job) = query(&format!(
        "SELECT j.id::text,j.payload FROM public.document_automation_jobs j
         WHERE j.idempotency_key='document_revision:'||$1 AND {READY}
         FOR UPDATE SKIP LOCKED"
    ))
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(false);
    };
    let job_id: String = job.try_get("id")?;
    let payload: Value = job.try_get("payload")?;
    let pending = serde_json::from_value::<Pending>(payload)
        .ok()
        .filter(|pending| {
            pending.document_id == id
                && pending.revision > 0
                && pending.author_agent_id.is_none_or(|agent| agent > 0)
                && pending.author_user_id.is_none_or(|user| user > 0)
                && pending
                    .task_id
                    .as_deref()
                    .is_none_or(|task| native_resource_id(task).as_deref() == Ok(task))
        });
    let mut fault = None;
    if let Some(pending) = pending {
        if !document.try_get::<bool, _>("deleted")?
            && pending.revision == document.try_get::<i32, _>("revision")?
        {
            let latest = query(
                "SELECT revision,content_hash FROM public.document_revisions
                 WHERE document_id=$1::text::uuid ORDER BY revision DESC LIMIT 1",
            )
            .bind(&id)
            .fetch_optional(&mut *tx)
            .await?;
            let digest: &str = document.try_get("content_hash")?;
            let mut same = false;
            if let Some(latest) = latest {
                same = latest.try_get::<&str, _>("content_hash")? == digest;
                let revision: i32 = latest.try_get("revision")?;
                if revision > pending.revision || revision == pending.revision && !same {
                    fault = Some("The retained Text revision conflicts with the checkpoint");
                }
            }
            if !same && fault.is_none() {
                // A failed INSERT rolls back its acknowledgement as well.
                // Only authors still represented by live foreign keys are
                // restored to a historical row after an account deletion.
                let mut savepoint = tx.begin().await?;
                let insert = query(
                    "INSERT INTO public.document_revisions(id,document_id,revision,provider_code,resource_id,
                        content,content_hash,document_content_version,content_type,media_type,
                        content_profile_version,format_version,filename,title,metadata,temporal,
                        author_agent_id,author_user_id,task_id,document_append,storage_kind)
                     SELECT gen_random_uuid(),d.id,d.revision,d.provider_code,d.resource_id,d.content,
                        d.content_hash,true,d.content_type,d.media_type,d.content_profile_version,d.format_version,
                        d.filename,d.title,d.metadata,d.temporal,
                        (SELECT id FROM public.agents WHERE id=$2),
                        (SELECT id FROM public.users WHERE id=$3),
                        (SELECT id FROM public.tasks WHERE id=$4::text::uuid),$5,d.storage_kind
                     FROM public.documents d WHERE d.id=$1::text::uuid AND
                        d.content_hash=encode(sha256(convert_to(d.content,'UTF8')),'hex')",
                ).bind(&id).bind(pending.author_agent_id).bind(pending.author_user_id)
                    .bind(pending.task_id).bind(pending.document_append).execute(&mut *savepoint).await;
                match insert {
                    Ok(inserted) => {
                        savepoint.commit().await?;
                        if inserted.rows_affected() != 1 {
                            fault = Some("The live Text does not match the checkpoint digest");
                        }
                    }
                    Err(_) => {
                        savepoint.rollback().await?;
                        // Failed seals never claim success or starve a later document.
                        query(
                            "UPDATE public.document_automation_jobs SET
                             status=CASE WHEN attempts+1<5 THEN 'pending' ELSE 'error' END,
                             available_at=now()+least(300,30*(attempts+1))*interval '1 second',locked_at=NULL,
                             last_error='Unable to seal Text revision',attempts=attempts+1,updated_at=now()
                             WHERE id=$1::text::uuid",
                        ).bind(&job_id).execute(&mut *tx).await?;
                        tx.commit().await?;
                        return Ok(true);
                    }
                }
            }
        }
    } else {
        fault = Some("Invalid Text revision job");
    }
    query(
        "UPDATE public.document_automation_jobs SET status=$2,locked_at=NULL,
           last_error=$3,attempts=attempts+1,updated_at=now() WHERE id=$1::text::uuid",
    )
    .bind(job_id)
    .bind(if fault.is_some() { "error" } else { "success" })
    .bind(fault)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}
