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
    stage_projection(db, document, attachment, false).await
}

/// The Doc create transaction owns both the new source and this work item.
pub async fn stage_creation_projection(db: &mut PgConnection, document: &str) -> Result<(), Error> {
    stage_projection(db, document, "create", false).await
}

/// The graph adapter reads the folder's canonical owner and entire current
/// tree when it consumes this work. No title or private ACL is sent in the job.
pub async fn stage_folder_creation_projection(
    db: &mut PgConnection,
    folder: &str,
) -> Result<(), Error> {
    stage_projection(db, folder, "create-folder", true).await
}

/// A folder rename does not change its placement version. A distinct write
/// transaction can stage another refresh of the canonical current title.
pub async fn stage_folder_rename_projection(
    db: &mut PgConnection,
    folder: &str,
) -> Result<(), Error> {
    query(
        "INSERT INTO public.memory_automation_jobs(id,kind,idempotency_key,payload)
         VALUES(gen_random_uuid(),'document_projection',
           'document_projection:'||$1||':rename-folder:'||pg_current_xact_id()::text,
           jsonb_build_object('identity',$1::text,'folder',true)) ON CONFLICT(idempotency_key) DO NOTHING",
    ).bind(folder).execute(db).await?;
    Ok(())
}

pub async fn stage_revision_projection(
    db: &mut PgConnection,
    document: &str,
    lock_version: i32,
) -> Result<(), Error> {
    stage_projection(db, document, &format!("revision:{lock_version}"), false).await
}

/// A personal placement can change without incrementing the Document's
/// lock. Use the caller's transaction identity to stage one current-source
/// refresh per command without suppressing a later move at the same version.
pub async fn stage_classification_projection(
    db: &mut PgConnection,
    document: &str,
) -> Result<(), Error> {
    query(
        "INSERT INTO public.memory_automation_jobs(id,kind,idempotency_key,payload)
         VALUES(gen_random_uuid(),'document_projection',
           'document_projection:'||$1||':classification:'||pg_current_xact_id()::text,
           jsonb_build_object('identity',$1::text,'folder',false)) ON CONFLICT(idempotency_key) DO NOTHING",
    ).bind(document).execute(db).await?;
    Ok(())
}

async fn stage_projection(
    db: &mut PgConnection,
    identity: &str,
    operation: &str,
    folder: bool,
) -> Result<(), Error> {
    query(
        "INSERT INTO public.memory_automation_jobs (id, kind, idempotency_key, payload)
         VALUES (gen_random_uuid(), 'document_projection', 'document_projection:' || $1 || ':' || $2,
                 jsonb_build_object('identity', $1::text, 'folder', $3::bool))
         ON CONFLICT (idempotency_key) DO NOTHING",
    )
    .bind(identity)
    .bind(operation)
    .bind(folder)
    .execute(db)
    .await?;
    Ok(())
}
