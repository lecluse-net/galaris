//! Rebuild only Document summary eligibility. Dream owns receipts and summaries.

use galaris_database::{
    Acquire, PgConnection, PgRow, Postgres, Row, Settings, Transaction, query, query_scalar,
};
use galaris_dbadmin::{
    native_action::sql_diagnostic,
    native_data::{Catalogue, ReconcileContext, ReconcileEvent},
};
use galaris_editorial::visible_stored_document_text;
use galaris_storage::{
    legacy_read::{native_resource_id, read_native_text},
    managed_read,
};
use sha2::{Digest, Sha256};

use super::dataset_summaries::{needs_summary, policy, python_space};
use crate::formats::{BinaryFormat, Registry};

#[path = "mindmap_summary.rs"]
mod mindmap_summary;

const KEY: &str = "app.document.current_summaries";
// Declarative PNG uses the existing drawing limit. An admitted WASM decoder
// has a tighter individual bound that is checked again by its host.
const MAX_BINARY_BYTES: usize = 8 * 1024 * 1024;
type Tx<'a> = Transaction<'a, Postgres>;

pub fn register<F>(catalogue: &mut Catalogue, load: F) -> Result<(), String>
where
    F: for<'a> AsyncFn(&'a mut PgConnection) -> Result<Registry, String> + 'static,
{
    catalogue.register_reconciler(
        KEY,
        KEY,
        &[
            "core.params.declarations",
            galaris_storage::dbadmin::DISK_IDENTITY,
        ],
        true,
        async move |ctx| reconcile(ctx, &load).await,
    )
}

/// Summary-only representation of an admitted Declarative v3 PNG codec.
/// It extracts no text and never becomes a web editor through this registry.
pub fn declarative_png_summary_format(
    code: String,
    provider: String,
    version: u32,
    digest: String,
    definition: &[u8],
) -> Result<BinaryFormat, &'static str> {
    crate::codecs::validate_declarative_png(definition)?;
    Ok(BinaryFormat {
        code,
        provider,
        version,
        media_type: "image/png".into(),
        import_extension: ".png".into(),
        archive_digest: digest,
        label_en: String::new(),
        label_fr: String::new(),
        editor: Vec::new(),
        starter: Vec::new(),
        codec: Box::new(|_: &[u8]| Ok(String::new())),
    })
}

fn collapse(value: &str) -> String {
    value
        .split(python_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

async fn reconcile(
    context: ReconcileContext<'_>,
    load: &impl for<'a> AsyncFn(&'a mut PgConnection) -> Result<Registry, String>,
) -> Result<(), String> {
    let database = context.database;
    let mut connection = database
        .connect_for_write("galaris-dbadmin-document-current-summaries")
        .await?;
    let mut tx = connection.begin().await.map_err(|error| {
        sql_diagnostic(database, "begin Document summary reconciliation", &error)
    })?;
    let result = async {
        // The composition root supplies the effective, signed codec selection
        // within this transaction; a revoked or unqualified release is absent.
        let formats = load(&mut *tx).await?;
        apply(&mut tx, context, &formats).await
    }
    .await;
    match result {
        Ok(()) => tx.commit().await.map_err(|error| {
            sql_diagnostic(database, "commit Document summary eligibility", &error)
        }),
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!(
                "{cause}\n{}",
                sql_diagnostic(database, "roll back Document summary eligibility", &error)
            )),
        },
    }
}

async fn legacy_text(
    tx: &mut Tx<'_>,
    database: &Settings,
    id: &str,
    row: &PgRow,
) -> Result<String, String> {
    if let Some(content) = row.get::<Option<String>, _>("content") {
        return Ok(content);
    }
    if row.get::<&str, _>("provider_code") != "native" {
        return Err("The Document summary source is not owned by native storage".into());
    }
    let pointer: &str = row.get("resource_id");
    let file = native_resource_id(pointer)?;
    // An old opaque pointer can have been moved inline in its own history.
    // Never use another Document's revision to satisfy this reference.
    let retained: Vec<String> = query_scalar("SELECT DISTINCT content FROM public.document_revisions
        WHERE document_id=$1::text::uuid AND provider_code='native' AND resource_id=$2 AND content IS NOT NULL LIMIT 2")
        .bind(id).bind(pointer).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read retained Document summary source", &error))?;
    let body = match retained.as_slice() {
        [] => read_native_text(&file)?,
        [content] => content.clone(),
        _ => {
            return Err("The retained Document summary source contains contradictory bytes".into());
        }
    };
    if format!("{:x}", Sha256::digest(body.as_bytes())) != row.get::<&str, _>("content_hash") {
        return Err("The retained Document summary source does not match the recorded hash".into());
    }
    Ok(body)
}

async fn normalized(
    tx: &mut Tx<'_>,
    database: &Settings,
    formats: &Registry,
    id: &str,
    row: &PgRow,
) -> Result<Option<String>, String> {
    let code: &str = row.get("document_format");
    if matches!(code, "text" | "mindmap") {
        if row.get::<&str, _>("storage_kind") != "text" {
            return Err("The Document summary source is not text".into());
        }
        let text = legacy_text(tx, database, id, row).await?;
        let extracted = if code == "mindmap" {
            mindmap_summary::extract(&text)?
        } else {
            visible_stored_document_text(&text, false)
                .map_err(|_| "Cannot extract visible text from the Document summary source")?
        };
        return Ok(Some(collapse(&extracted)));
    }

    let version = u32::try_from(row.get::<i32, _>("format_version")).ok();
    let Some(codec) =
        version.and_then(|version| formats.summary_codec(code, version, row.get("media_type")))
    else {
        // A release can be selected for new Documents while older versions
        // remain stored. Do not read those bytes through a different codec.
        return Ok(None);
    };
    let file: Option<&str> = row.get("file_id");
    let resource: &str = row.get("resource_id");
    if row.get::<&str, _>("provider_code") != "native"
        || row.get::<&str, _>("storage_kind") != "file"
        || file != Some(resource)
    {
        return Err(
            "The signed Document summary source does not have a canonical file binding".into(),
        );
    }
    let file = managed_read::registered(&mut **tx, resource)
        .await
        .map_err(|error| {
            sql_diagnostic(database, "inspect signed Document summary source", &error)
        })?
        .ok_or("The signed Document summary file is unavailable")?;
    let bytes = tokio::task::spawn_blocking(move || file.read_bounded(MAX_BINARY_BYTES)).await
        .map_err(|_| "Cannot read the signed Document summary file")?
        .map_err(|_| "The signed Document summary file failed bound-volume, length or integrity verification")?;
    if format!("{:x}", Sha256::digest(&bytes)) != row.get::<&str, _>("content_hash") {
        return Err("The signed Document summary source does not match the recorded hash".into());
    }
    Ok(Some(collapse(&codec.extract(&bytes)?)))
}

async fn apply(
    tx: &mut Tx<'_>,
    mut context: ReconcileContext<'_>,
    formats: &Registry,
) -> Result<(), String> {
    let database = context.database;
    let policy = policy(tx, &mut context).await?;
    let codes = ["text", "mindmap"]
        .into_iter()
        .chain(formats.available())
        .collect::<Vec<_>>();
    let mut cursor: Option<String> = None;
    loop {
        // Bounded IDs per batch, but only one potentially large source body in memory.
        let ids: Vec<String> = query_scalar(
            "SELECT id::text FROM public.documents WHERE document_format=ANY($1::text[]) AND deleted_at IS NULL
             AND ($2::text IS NULL OR id>$2::text::uuid) ORDER BY id LIMIT 100 FOR UPDATE",
        ).bind(&codes).bind(cursor.as_deref()).fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "lock the next current Document summary batch", &error))?;
        if ids.is_empty() {
            return Ok(());
        }
        for id in &ids {
            let row = query(
                "SELECT content, content_hash, document_format, provider_code, storage_kind, resource_id,
                    file_id::text, format_version, media_type, summary_content, summary_media_type,
                    summary_size_bytes, summary_pending, summary_generated, summary_source_text
                 FROM public.documents WHERE id=$1::text::uuid",
            ).bind(id).fetch_one(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "read current Document summary eligibility inputs", &error))?;
            let Some(current) = normalized(tx, database, formats, id, &row).await? else {
                (context.report)(ReconcileEvent::Notice {
                    object: id.clone(),
                    message: "No effective signed codec matches the stored Document format version and media type".into(),
                })?;
                continue;
            };
            let present = match row.get::<Option<&str>, _>("summary_content") {
                None => row.get::<i64, _>("summary_size_bytes") != 0,
                Some(content) if row.get::<&str, _>("summary_media_type") == "text/plain" => {
                    !content.trim_matches(python_space).is_empty()
                }
                Some(content) => !visible_stored_document_text(content, false)
                    .map_err(|_| "Cannot extract visible text from the retained Document summary")?
                    .trim_matches(python_space)
                    .is_empty(),
            };
            let needed = needs_summary(
                &current,
                present,
                row.get("summary_generated"),
                row.get("summary_source_text"),
                &policy,
            );
            if needed != row.get::<bool, _>("summary_pending") {
                // This mirrors the ORM version change. Old Dream receipts
                // cannot publish over a change in eligibility, or a manual edit.
                query("UPDATE public.documents SET summary_pending=$2, lock_version=lock_version+1, updated_at=now()
                       WHERE id=$1::text::uuid")
                    .bind(id).bind(needed).execute(&mut **tx).await
                    .map_err(|error| sql_diagnostic(database, "publish current Document summary eligibility", &error))?;
            }
        }
        cursor = ids.into_iter().last();
        (context.report)(ReconcileEvent::Progress)?;
    }
}
