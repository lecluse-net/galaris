//! Promote historical JSON Documents in place without replacing their identity or ACL.

use galaris_database::{PgRow, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, NativeAction, Trigger, sql_diagnostic};
use galaris_storage::legacy_read::{native_resource_id, read_managed_text, read_native_text};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) struct LegacyDatasets;

impl NativeAction for LegacyDatasets {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.dataset.legacy_documents", phase: "after_expand",
            checksum: "dataset-additive-authority-v1", compatible_checksums: &[], required: true,
            requires_schema: &["documents.document_format", "document_revisions", "dataset_aliases",
                "dataset_app_consents", "dataset_write_budgets", "dataset_attachments"],
            when_any: &[Trigger::TableAdded("datasets")],
        }
    }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
        let legacy = source_predicate(tx, database).await?;
        query_scalar(&format!("SELECT NOT EXISTS(SELECT 1 FROM public.documents d WHERE {legacy})"))
            .fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify historical Data documents were promoted", &error))
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        galaris_share::transfer_legacy_sharing(tx, database).await?;
        // Freeze old membership before pagination and serialize writers with
        // the authority being copied. Readers can continue during this action.
        query("LOCK TABLE public.documents, public.document_revisions, public.document_app_grants,
                    public.document_app_write_budgets IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "freeze historical Data documents and app permissions", &error))?;
        let legacy = source_predicate(tx, database).await?;
        loop {
            let rows = query(&format!(
                "SELECT id::text,revision,provider_code,resource_id,content,file_id::text,metadata::text
                 FROM public.documents d WHERE {legacy} ORDER BY id LIMIT 16",
            )).fetch_all(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "read the next historical Data document batch", &error))?;
            if rows.is_empty() { return Ok(()); }
            for row in &rows { transfer(tx, database, row).await?; }
        }
    }
}

async fn source_predicate(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<&'static str, String> {
    let old_type = query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM information_schema.columns WHERE table_schema='public'
           AND table_name='documents' AND column_name='document_type')",
    ).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "inspect the old Data document format", &error))?;
    Ok(if old_type {
        "(d.document_format='dataset' OR (d.document_type='dataset' AND d.document_format IS DISTINCT FROM 'data'))"
    } else { "d.document_format='dataset'" })
}

fn text_content(row: &PgRow, database: &Settings) -> Result<String, String> {
    let decode = |e| sql_diagnostic(database, "decode historical Data document storage", &e);
    if row.try_get::<&str, _>("provider_code").map_err(decode)? != "native" {
        return Err("Dataset transfer never downloads an external resource or revision".into());
    }
    let pointer = native_resource_id(row.try_get("resource_id").map_err(decode)?)?;
    if let Some(content) = row.try_get::<Option<String>, _>("content").map_err(decode)? {
        return Ok(content);
    }
    if let Some(file_id) = row.try_get::<Option<&str>, _>("file_id").map_err(decode)? {
        return read_managed_text(file_id);
    }
    read_native_text(&pointer)
}

fn digest(content: &str) -> String { format!("{:x}", Sha256::digest(content.as_bytes())) }

async fn transfer(tx: &mut Transaction<'_, Postgres>, database: &Settings, row: &PgRow) -> Result<(), String> {
    let decode = |e| sql_diagnostic(database, "decode historical Data document", &e);
    let identity: &str = row.try_get("id").map_err(decode)?;
    let current_revision: i32 = row.try_get("revision").map_err(decode)?;
    let current_file: Option<&str> = row.try_get("file_id").map_err(decode)?;
    let body = text_content(row, database)?;
    let current_hash = digest(&body);
    let metadata: Value = serde_json::from_str(row.try_get("metadata").map_err(decode)?)
        .map_err(|_| "Historical Data document metadata is not valid JSON")?;
    let mut revision_proof = serde_json::Map::new();
    let revisions = query(
        "SELECT id::text,revision,provider_code,resource_id,content,file_id::text
         FROM public.document_revisions WHERE document_id=$1::text::uuid ORDER BY revision",
    ).bind(identity).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read historical Data document revisions", &error))?;
    for revision in &revisions {
        let id: &str = revision.try_get("id").map_err(decode)?;
        let number: i32 = revision.try_get("revision").map_err(decode)?;
        let bytes = text_content(revision, database)?;
        let hash = digest(&bytes);
        if number == current_revision && hash != current_hash {
            return Err("The current Dataset bytes differ from the historical revision with the same number".into());
        }
        revision_proof.insert(number.to_string(), Value::String(hash.clone()));
        // Keep original managed-file bindings (and their retention roots)
        // for history. Only materialize bytes for retired opaque pointers.
        query("UPDATE public.document_revisions SET document_content_version=true,
                   content=CASE WHEN file_id IS NULL THEN $2 ELSE content END,
                   content_hash=$3 WHERE id=$1::text::uuid")
            .bind(id).bind(bytes).bind(hash).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "retain a historical Data document revision", &error))?;
    }
    query("UPDATE public.documents SET document_format='data',provider_code='native',
              content=$2,content_hash=$3,size_bytes=octet_length($2),
              storage_kind='text',file_id=NULL,content_type='text',media_type='application/json',
              content_profile_version=NULL,search_text=$2 WHERE id=$1::text::uuid")
        .bind(identity).bind(&body).bind(&current_hash).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "promote legacy JSON to the Data document authority", &error))?;
    if !revision_proof.contains_key(&current_revision.to_string()) {
        query("INSERT INTO public.document_revisions(id,document_id,revision,provider_code,resource_id,
                  content,content_hash,document_content_version,content_type,media_type,title,metadata,file_id,storage_kind)
               SELECT gen_random_uuid(),id,revision,provider_code,resource_id,
                  CASE WHEN $2::text IS NULL THEN content END,content_hash,true,content_type,media_type,title,metadata,
                  $2::text::uuid,CASE WHEN $2::text IS NULL THEN 'text' ELSE 'file' END
               FROM public.documents WHERE id=$1::text::uuid")
            .bind(identity).bind(current_file).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "create the missing current Data document revision", &error))?;
    }
    copy_app_authority(tx, database, identity).await?;
    copy_attachments(tx, database, identity, &metadata).await?;
    let mut revision_content = revision_proof.clone();
    revision_content.insert(current_revision.to_string(), Value::String(current_hash.clone()));
    let verified: bool = query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.documents d WHERE d.id=$1::text::uuid
               AND d.document_format='data' AND d.content_hash=$3
               AND d.content_hash=encode(sha256(convert_to(d.content,'UTF8')),'hex'))
         AND NOT EXISTS(SELECT 1 FROM jsonb_each_text($2::text::jsonb) proof
             WHERE NOT EXISTS(SELECT 1 FROM public.document_revisions r
                 WHERE r.document_id=$1::text::uuid AND r.revision=proof.key::integer
                   AND r.document_content_version IS TRUE AND r.content_hash=proof.value
                   AND (r.file_id IS NOT NULL OR encode(sha256(convert_to(r.content,'UTF8')),'hex')=proof.value)))",
    ).bind(identity).bind(Value::Object(revision_content).to_string()).bind(&current_hash).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify current and historical Data document revision bytes", &error))?;
    if !verified {
        return Err("Data document revision verification failed".into());
    }
    let manifest = json!({"revisions": revision_proof}).to_string();
    query("INSERT INTO public.dataset_aliases(id,legacy_document_id,dataset_id,source_revision,source_hash,manifest)
           VALUES(gen_random_uuid(),$1::text::uuid,$1::text::uuid,$2,$3,$4::text::jsonb) ON CONFLICT DO NOTHING")
        .bind(identity).bind(current_revision).bind(&current_hash).bind(&manifest).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "record Data identity and exact revision fingerprints", &error))?;
    let equivalent: bool = query_scalar("SELECT EXISTS(SELECT 1 FROM public.dataset_aliases
        WHERE legacy_document_id=$1::text::uuid AND dataset_id=$1::text::uuid
          AND source_revision=$2 AND source_hash=$3 AND manifest=$4::text::jsonb)")
        .bind(identity).bind(current_revision).bind(&current_hash).bind(&manifest).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify the stored Data identity and exact revision fingerprints", &error))?;
    if !equivalent {
        return Err("Conflicting historical Data identity proofs".into());
    }
    Ok(())
}

async fn copy_app_authority(tx: &mut Transaction<'_, Postgres>, database: &Settings, identity: &str) -> Result<(), String> {
    for (stage, sql, proof, conflict) in [
        ("transfer Data app consents", "INSERT INTO public.dataset_app_consents(id,dataset_id,document_id,user_id,
             app_key,alias,document_revision,access,created_at,created_by,updated_at,updated_by,deleted_at,deleted_by)
         SELECT id,dataset_id,document_id,user_id,app_key,alias,document_revision,access,created_at,
             created_by,updated_at,updated_by,deleted_at,deleted_by FROM public.document_app_grants WHERE dataset_id=$1::text::uuid
         ON CONFLICT DO NOTHING",
         "SELECT NOT EXISTS(SELECT 1 FROM public.document_app_grants src WHERE src.dataset_id=$1::text::uuid
             AND NOT EXISTS(SELECT 1 FROM public.dataset_app_consents dst
                 WHERE dst.id=src.id
                   AND (dst.dataset_id,dst.document_id,dst.user_id,dst.app_key,dst.alias,dst.document_revision,dst.access,
                        dst.created_at,dst.created_by,dst.updated_at,dst.updated_by,dst.deleted_at,dst.deleted_by)
                       IS NOT DISTINCT FROM
                       (src.dataset_id,src.document_id,src.user_id,src.app_key,src.alias,src.document_revision,src.access,
                        src.created_at,src.created_by,src.updated_at,src.updated_by,src.deleted_at,src.deleted_by)))",
         "Conflicting historical Data app consents"),
        ("transfer Data app write budgets", "INSERT INTO public.dataset_write_budgets(id,dataset_id,user_id,
             window_start,writes,bytes_written) SELECT id,dataset_id,user_id,window_start,writes,bytes_written
         FROM public.document_app_write_budgets WHERE dataset_id=$1::text::uuid ON CONFLICT DO NOTHING",
         "SELECT NOT EXISTS(SELECT 1 FROM public.document_app_write_budgets src WHERE src.dataset_id=$1::text::uuid
             AND NOT EXISTS(SELECT 1 FROM public.dataset_write_budgets dst WHERE dst.dataset_id=src.dataset_id
               AND dst.user_id=src.user_id AND (dst.window_start,dst.writes,dst.bytes_written)
                   =(src.window_start,src.writes,src.bytes_written)))",
         "Conflicting historical Data app write budgets"),
    ] {
        query(sql).bind(identity).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, stage, &error))?;
        // A compatibility run may already have populated an equivalent budget.
        // In that case its ID and original row version remain authoritative.
        let equivalent: bool = query_scalar(proof).bind(identity).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, stage, &error))?;
        if !equivalent {
            return Err(conflict.into());
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct LegacyAttachment {
    id: String,
    name: String,
    media_type: String,
    size_bytes: u32,
    created_at: String,
}

async fn copy_attachments(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, identity: &str, metadata: &Value,
) -> Result<(), String> {
    let Some(active) = metadata.get("document_attachments").map_or(Some(&[][..]), |items| {
        items.as_array().map(Vec::as_slice)
    }) else { return Ok(()); };
    let retained = metadata.get("retained_document_attachments").and_then(Value::as_array);
    for item in active.iter().chain(retained.into_iter().flatten()) {
        let Ok(attachment) = serde_json::from_value::<LegacyAttachment>(item.clone()) else { continue; };
        let Ok(id) = native_resource_id(&attachment.id) else { continue; };
        let size = i32::try_from(attachment.size_bytes).map_err(|_| "Legacy Data attachment size exceeds PostgreSQL integer")?;
        // Active and retained metadata can refer to the same attachment. Match
        // normalized fields without updating an existing projection or its audit.
        let equivalent: bool = query_scalar("WITH expected AS (
                 SELECT $2::text::uuid AS id,$1::text::uuid AS dataset_id,
                   coalesce('file://' || f.id::text,source.uri) AS uri,$3::text AS name,$4::text AS media_type,
                   $5::integer AS size_bytes,f.id AS file_id,f.sha256,$6::text::timestamptz AS created_at
                 FROM (SELECT 'document://' || $1::text || '/attachments/' || $2::text AS uri) source
                 LEFT JOIN public.file_aliases a ON a.uri=source.uri
                 LEFT JOIN public.files f ON f.id=coalesce(a.file_id,$2::text::uuid)
               ), inserted AS (
                 INSERT INTO public.dataset_attachments(id,dataset_id,uri,name,media_type,size_bytes,file_id,sha256,created_at)
                 SELECT * FROM expected WHERE true ON CONFLICT DO NOTHING RETURNING id
               ) SELECT EXISTS(SELECT 1 FROM inserted) OR EXISTS(SELECT 1 FROM expected e
                 JOIN public.dataset_attachments d ON d.id=e.id
                 WHERE (d.dataset_id,d.uri,d.name,d.media_type,d.size_bytes,d.file_id,d.sha256,d.created_at)
                    IS NOT DISTINCT FROM (e.dataset_id,e.uri,e.name,e.media_type,e.size_bytes,e.file_id,e.sha256,e.created_at))")
            .bind(identity).bind(id).bind(attachment.name).bind(attachment.media_type).bind(size)
            .bind(attachment.created_at).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "transfer the historical Data attachment reference", &error))?;
        if !equivalent {
            return Err("Conflicting historical Data attachment references".into());
        }
    }
    Ok(())
}
