//! Document-owned publication used by the historical Memory editorial action.

use galaris_database::{PgRow, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_storage::legacy_read::{native_resource_id, read_native_text};

/// Read under the same row lock as publication. Do not copy bytes owned by
/// another Document or by a different resource domain.
pub async fn lock_source(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, id: &str,
) -> Result<Option<PgRow>, String> {
    query("SELECT id::text, provider_code, resource_id, content, content_hash, title,
                  media_type, deletion_protected, summary_content_hash, storage_kind
           FROM public.documents WHERE id=$1::text::uuid AND deleted_at IS NULL
             AND content_type='text' AND media_type IN ('text/plain','text/markdown','text/html')
             AND content_profile_version IS NULL FOR UPDATE")
        .bind(id).fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "lock linked editorial Document", &error))
}

pub async fn read_source(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, id: &str, row: &PgRow,
) -> Result<String, String> {
    if row.get::<&str, _>("provider_code") != "native" || row.get::<&str, _>("storage_kind") != "text" {
        return Err("The historical editorial Document text is not owned by native text storage".into());
    }
    let pointer: &str = row.get("resource_id");
    let native = native_resource_id(pointer)?;
    if let Some(content) = row.get::<Option<String>, _>("content") {
        return Ok(content);
    }
    let history: Vec<String> = query_scalar(
        "SELECT DISTINCT content FROM public.document_revisions
         WHERE document_id=$1::text::uuid AND provider_code='native' AND resource_id=$2 AND content IS NOT NULL LIMIT 2",
    ).bind(id).bind(pointer).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "resolve the original Document text", &error))?;
    match history.as_slice() {
        [] => read_native_text(&native),
        [content] => Ok(content.clone()),
        _ => Err("The original Document text has contradictory historical bytes".into()),
    }
}

pub struct Publication<'a> {
    pub original: &'a str,
    pub html: &'a str,
    pub digest: &'a str,
    pub visible: &'a str,
    pub warnings: Option<&'a str>,
}

pub async fn publish(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, id: &str, result: Publication<'_>,
) -> Result<(), String> {
    // Older rows can predate immutable history. Retain the source before
    // replacing its pointer and never overwrite a conflicting revision.
    query(
        "INSERT INTO public.document_revisions(id,document_id,revision,provider_code,resource_id,content,
             content_hash,document_content_version,content_type,media_type,content_profile_version,format_version,
             filename,title,metadata,temporal,storage_kind)
         SELECT gen_random_uuid(),id,revision,provider_code,resource_id,content,content_hash,true,
             content_type,media_type,content_profile_version,format_version,filename,title,metadata,temporal,storage_kind
         FROM public.documents WHERE id=$1::text::uuid ON CONFLICT(document_id,revision) DO NOTHING",
    ).bind(id).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "retain the original editorial Document revision", &error))?;
    let retained: bool = query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.document_revisions r JOIN public.documents d
           ON d.id=r.document_id AND d.revision=r.revision WHERE d.id=$1::text::uuid
           AND r.provider_code=d.provider_code AND r.resource_id=d.resource_id
           AND r.content_hash=d.content_hash AND r.media_type=d.media_type
           AND (r.content=$2 OR (r.content IS NULL AND d.content IS NULL)))",
    ).bind(id).bind(result.original).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "prove retention of the original editorial Document", &error))?;
    if !retained {
        return Err("The editorial Document has a conflicting original revision".into());
    }
    query(
        "WITH changed AS (
           UPDATE public.documents SET resource_id=gen_random_uuid()::text,content=$2,content_hash=$3,
             size_bytes=octet_length($2),search_text=$4,media_type='text/html',content_profile_version=1,
             revision=revision+1,lock_version=lock_version+1,updated_at=now(),
             metadata=CASE WHEN $5::text IS NULL THEN metadata
               ELSE metadata || jsonb_build_object('html_conversion_warnings',$5::text::jsonb) END
           WHERE id=$1::text::uuid RETURNING *
         )
         INSERT INTO public.document_revisions(id,document_id,revision,provider_code,resource_id,content,
             content_hash,document_content_version,content_type,media_type,content_profile_version,format_version,
             filename,title,metadata,temporal,storage_kind)
         SELECT gen_random_uuid(),id,revision,provider_code,resource_id,content,content_hash,true,
             content_type,media_type,content_profile_version,format_version,filename,title,metadata,temporal,storage_kind
         FROM changed",
    ).bind(id).bind(result.html).bind(result.digest).bind(result.visible).bind(result.warnings)
        .execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "publish the new immutable editorial Document revision", &error))?;
    Ok(())
}
