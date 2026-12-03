//! Memory owns delivery of the optional projection of a live Document source.

use galaris_database::{Error, PgConnection, query};

/// One durable refresh for this mutation. The existing worker rereads the
/// Document and its access at execution, rather than copying content or ACLs
/// into the job. The caller's transaction controls visibility of the work.
pub async fn stage_attachment_projection(
    db: &mut PgConnection,
    document: &str,
    attachment: &str,
) -> Result<(), Error> {
    query(
        "INSERT INTO public.memory_automation_jobs (id, kind, idempotency_key, payload)
         VALUES (gen_random_uuid(), 'document_projection', 'document_projection:' || $1 || ':' || $2,
                 jsonb_build_object('identity', $1::text, 'folder', false))
         ON CONFLICT (idempotency_key) DO NOTHING",
    )
    .bind(document)
    .bind(attachment)
    .execute(db)
    .await?;
    Ok(())
}
