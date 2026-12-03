//! Convert historical editorial sources without discarding the original bytes.

use galaris_database::{PgRow, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, NativeAction, Trigger, sql_diagnostic};
use galaris_document::editorial_migration as document;
use galaris_editorial::{Format, Profile, convert_historical_fragment, visible_text};
use sha2::{Digest, Sha256};

use crate::{semantic_reconciliation::fingerprint, text_source::read_body};

#[cfg(test)]
#[path = "editorial_migration_tests.rs"]
mod tests;

pub(super) const KEY: &str = "app.memory.editorial_html";
const PENDING: &str = "
    FROM public.memory_items m
    LEFT JOIN public.documents d ON d.id=m.id AND m.node_kind='document' AND d.deleted_at IS NULL
    WHERE m.deleted_at IS NULL AND CASE WHEN d.id IS NOT NULL THEN
        d.content_type='text' AND d.media_type IN ('text/markdown','text/plain','text/html')
          AND d.content_profile_version IS NULL
    ELSE m.content_type='text' AND m.media_type IN ('text/markdown','text/plain','text/html')
          AND m.content_profile_version IS NULL
          AND NOT (m.node_kind='document' AND m.resource_id='' AND coalesce(m.content,'')='')
    END";

pub(super) struct EditorialHtml;

impl NativeAction for EditorialHtml {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: KEY, phase: "after_expand", checksum: "editorial-html-profile-1-preserve-sources",
            required: true, compatible_checksums: &[],
            requires_schema: &["memory_items.content_profile_version", "documents.content_profile_version"],
            when_any: &[Trigger::ColumnAdded("memory_items.content_profile_version")],
        }
    }

    fn can_resume_on_current_schema(&self) -> bool { true }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
        query_scalar(&format!("SELECT NOT EXISTS(SELECT 1 {PENDING})")).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify historical Memory editorial conversion", &error))
    }

    async fn apply(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _: bool) -> Result<(), String> {
        let rows = query(&format!(
            "SELECT m.id::text, m.node_kind, m.keywords::text, d.id IS NOT NULL AS linked {PENDING}
             ORDER BY m.id LIMIT 500 FOR UPDATE OF m SKIP LOCKED",
        )).fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "lock a historical Memory editorial batch", &error))?;
        if rows.is_empty() { return Ok(()); }
        let byte_limit = galaris_params::memory_resource_max_bytes(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "read the historical resource byte limit", &error))?;
        let mut converted = 0;
        let mut exceptions = 0;
        for row in &rows {
            if convert(tx, database, row, byte_limit).await? { converted += 1; } else { exceptions += 1; }
        }
        if exceptions != 0 {
            // Deliberately omit titles, paths, markup and parser diagnostics. The
            // unchanged sources and the non-terminal DbAdmin receipt are the
            // durable evidence. An operator can inspect these rows by state.
            eprintln!("DbAdmin {KEY}: {} converted, {exceptions} retained for review or retry", converted);
        }
        Ok(())
    }
}

async fn convert(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, subject: &PgRow, byte_limit: u64,
) -> Result<bool, String> {
    let id: &str = subject.get("id");
    let linked: bool = subject.get("linked");
    let source = if linked {
        let Some(row) = document::lock_source(tx, database, id).await? else { return Ok(false); };
        row
    } else {
        query(
            "SELECT provider_code,resource_id,content,content_hash,title,media_type,deletion_protected
             FROM public.memory_items WHERE id=$1::text::uuid",
        ).bind(id).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "read the locked historical Memory source", &error))?
    };
    let bytes = if linked {
        document::read_source(tx, database, id, &source).await
    } else {
        read_body(tx, database, id, &source).await
    };
    let original = match bytes {
        Ok(text) => text,
        Err(cause) if cause == "Stored text resource is not valid UTF-8" => return Ok(false),
        Err(cause) => return Err(cause),
    };
    let recorded: &str = source.get("content_hash");
    if format!("{:x}", Sha256::digest(original.as_bytes())) != recorded {
        return Err("The historical editorial text does not match the recorded content hash".into());
    }
    let profile = if subject.get::<&str, _>("node_kind") == "document" && !source.get::<bool, _>("deletion_protected") {
        Profile::Document
    } else {
        Profile::RichText
    };
    let format = match source.get::<&str, _>("media_type") {
        "text/markdown" => Format::Markdown,
        "text/plain" => Format::PlainText,
        "text/html" => Format::Html,
        _ => return Err("The historical editorial source format changed while locked".into()),
    };
    // As in the original handler, an invalid fragment does not prevent other
    // valid rows in this batch from committing. The postcondition stays open.
    let Ok(result) = convert_historical_fragment(&original, format, profile) else { return Ok(false); };
    if result.html.len() as u64 > byte_limit {
        return Err("The migrated editorial body exceeds the configured resource byte limit".into());
    }
    let visible = visible_text(&result.html, false).map_err(|_| "Cannot extract converted editorial text")?;
    let digest = format!("{:x}", Sha256::digest(result.html.as_bytes()));
    let keywords: Vec<String> = serde_json::from_str(subject.get("keywords"))
        .map_err(|_| "Invalid keywords on a historical Memory editorial source")?;
    let summary = if linked { source.get::<&str, _>("summary_content_hash") } else { "" };
    let semantic = fingerprint(&digest, source.get("title"), &keywords, "text", "text/html", summary);
    let warnings = (!result.warnings.is_empty()).then(|| {
        serde_json::to_string(&result.warnings).expect("a sequence of static strings encodes as JSON")
    });
    if linked {
        document::publish(tx, database, id, document::Publication {
            original: &original, html: &result.html, digest: &digest, visible: &visible, warnings: warnings.as_deref(),
        }).await?;
        query("UPDATE public.memory_items SET search_text=$2,semantic_fingerprint=$3,lock_version=lock_version+1
               WHERE id=$1::text::uuid")
            .bind(id).bind(&visible).bind(&semantic).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "refresh the linked editorial Memory projection", &error))?;
    } else {
        retain_original(tx, database, id, &original).await?;
        query(PUBLISH).bind(id).bind(&result.html).bind(&digest).bind(&visible).bind(&semantic)
            .bind(warnings.as_deref()).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "publish the new immutable editorial Memory revision", &error))?;
    }
    Ok(true)
}

const PUBLISH: &str = "
    WITH changed AS (
      UPDATE public.memory_items SET resource_id=gen_random_uuid()::text,content=$2,content_hash=$3,
        size_bytes=octet_length($2),search_text=$4,media_type='text/html',content_profile_version=1,
        semantic_fingerprint=$5,revision=revision+1,lock_version=lock_version+1,
        metadata=CASE WHEN $6::text IS NULL THEN metadata
          ELSE metadata || jsonb_build_object('html_conversion_warnings',$6::text::jsonb) END
      WHERE id=$1::text::uuid RETURNING *
    )
    INSERT INTO public.memory_revisions(id,item_id,revision,provider_code,resource_id,content,content_hash,
        document_content_version,content_type,media_type,content_profile_version,filename,title,keywords,metadata,temporal)
    SELECT gen_random_uuid(),id,revision,provider_code,resource_id,content,content_hash,
        node_kind='document',content_type,media_type,content_profile_version,
        metadata->>'memory_filename',title,keywords,metadata,temporal
    FROM changed";

async fn retain_original(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, id: &str, body: &str,
) -> Result<(), String> {
    query(
        "INSERT INTO public.memory_revisions(id,item_id,revision,provider_code,resource_id,content,content_hash,
             document_content_version,content_type,media_type,content_profile_version,filename,title,keywords,metadata,temporal)
         SELECT gen_random_uuid(),id,revision,provider_code,resource_id,content,content_hash,
             node_kind='document',content_type,media_type,content_profile_version,
             metadata->>'memory_filename',title,keywords,metadata,temporal
         FROM public.memory_items WHERE id=$1::text::uuid ON CONFLICT(item_id,revision) DO NOTHING",
    ).bind(id).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "retain the original editorial Memory revision", &error))?;
    let retained: bool = query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.memory_revisions r JOIN public.memory_items m
           ON m.id=r.item_id AND m.revision=r.revision WHERE m.id=$1::text::uuid
           AND r.provider_code=m.provider_code AND r.resource_id=m.resource_id
           AND r.content_hash=m.content_hash AND r.media_type=m.media_type
           AND (r.content=$2 OR (r.content IS NULL AND m.content IS NULL)))",
    ).bind(id).bind(body).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "prove retention of the original editorial Memory", &error))?;
    if !retained {
        return Err("The editorial Memory has a conflicting original revision".into());
    }
    Ok(())
}
