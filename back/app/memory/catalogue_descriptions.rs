//! Remove historical machine-generated file descriptors without rewriting notes.

use galaris_database::{Acquire, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::{
    native_action::sql_diagnostic,
    native_data::{Catalogue, ReconcileContext, ReconcileEvent},
};
use galaris_editorial::visible_text;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{agent_source_projection::read_limit, text_source::read_body};

const KEY: &str = "app.memory.catalogue_descriptions";
const DESCRIPTOR_FIELDS: [&str; 8] = [
    "uri", "name", "media_type", "size", "modified_at", "revision", "checksum", "etag",
];

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler(
        "app.memory", KEY, &["app.memory.editorial_text"], true, reconcile,
    )
}

fn authored_remainder(source: &str) -> Option<&str> {
    let (header, remainder) = source.strip_prefix("<p>")?.split_once("</p>")?;
    let decoded = html_escape::decode_html_entities(header);
    let descriptor: Value = serde_json::from_str(&decoded).ok()?;
    let fields = descriptor.as_object()?;
    (fields.len() == DESCRIPTOR_FIELDS.len()
        && DESCRIPTOR_FIELDS.iter().all(|key| fields.contains_key(*key))
        && fields.get("uri").is_some_and(Value::is_string))
        .then_some(remainder)
}

async fn reconcile(context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    let mut connection = database.connect_for_write("galaris-dbadmin-catalogue-descriptors").await?;
    let mut tx = connection.begin().await
        .map_err(|error| sql_diagnostic(database, "begin catalogue descriptor repair", &error))?;
    let result = apply(&mut tx, context).await;
    match result {
        Ok(()) => tx.commit().await
            .map_err(|error| sql_diagnostic(database, "commit catalogue descriptor repair", &error)),
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\n{}", sql_diagnostic(database, "roll back catalogue descriptor repair", &error))),
        },
    }
}

async fn apply(tx: &mut Transaction<'_, Postgres>, context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    let mut cursor: Option<String> = None;
    let mut max_bytes = None;
    loop {
        let rows = query(
            r#"SELECT id::text, provider_code, resource_id, revision, content_hash, content
               FROM public.memory_items
               WHERE deleted_at IS NULL AND managed_source_kind='file_catalogue'
                 AND node_kind IN ('file','directory') AND media_type='text/html'
                 AND (metadata->>'catalogue_manual_content')::boolean IS NOT TRUE
                 AND metadata->'catalogue_descriptor_cleanup_version' IS DISTINCT FROM '1'::jsonb
                 AND search_text LIKE '{"uri":%'
                 AND ($1::text IS NULL OR id > $1::text::uuid)
               ORDER BY id LIMIT 250 FOR UPDATE"#,
        ).bind(cursor.as_deref()).fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "read historical catalogue descriptions", &error))?;
        if rows.is_empty() {
            return Ok(());
        }
        for row in rows {
            let id: String = row.get("id");
            let source = read_body(tx, database, &id, &row).await?;
            if let Some(remainder) = authored_remainder(&source) {
                let expected_hash: &str = row.get("content_hash");
                if format!("{:x}", Sha256::digest(source.as_bytes())) != expected_hash {
                    return Err("The original Memory catalogue description does not match its stored hash".into());
                }
                let notes = visible_text(remainder, false)
                    .map_err(|_| "Cannot extract visible text from the retained catalogue notes")?;
                let content = if notes.trim().is_empty() { "" } else { remainder };
                let limit = match max_bytes {
                    Some(limit) => limit,
                    None => {
                        let limit = read_limit(&mut **tx, database).await?;
                        max_bytes = Some(limit);
                        limit
                    }
                };
                if content.len() > limit {
                    return Err("The retained catalogue notes exceed the configured Memory byte limit".into());
                }
                let revision: i32 = row.get("revision");
                retain_origin(tx, database, &id, revision, &source).await?;
                publish(tx, database, &id, revision, content, &notes).await?;
            }
            cursor = Some(id);
        }
        (context.report)(ReconcileEvent::Progress)?;
    }
}

async fn retain_origin(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, id: &str, revision: i32, source: &str,
) -> Result<(), String> {
    // Normally the source is already revisioned. Older rows without a source
    // revision need a retention root before their current resource is replaced.
    query(
        "INSERT INTO public.memory_revisions(id,item_id,revision,provider_code,resource_id,content,
             content_hash,content_type,media_type,content_profile_version,title,filename,keywords,metadata)
         SELECT gen_random_uuid(),id,revision,provider_code,resource_id,$3,content_hash,
             content_type,media_type,content_profile_version,title,metadata->>'memory_filename',keywords,metadata
         FROM public.memory_items WHERE id=$1::text::uuid AND revision=$2
         ON CONFLICT(item_id,revision) DO NOTHING",
    ).bind(id).bind(revision).bind(source).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "retain the original catalogue description revision", &error))?;

    // Older rows can retain a pointer without storing its inline bytes. If
    // only the current row supplies those bytes, moving its pointer would
    // otherwise strand that history. Complete the existing exact revision.
    query(
        "UPDATE public.memory_revisions r SET content=$3 FROM public.memory_items i
         WHERE i.id=$1::text::uuid AND i.revision=$2 AND i.content IS NOT NULL
           AND r.item_id=i.id AND r.revision=i.revision AND r.content IS NULL
           AND r.provider_code=i.provider_code AND r.resource_id=i.resource_id AND r.content_hash=i.content_hash",
    ).bind(id).bind(revision).bind(source).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "retain missing inline catalogue history bytes", &error))?;

    // An existing revision can only protect the current body when their native
    // pointers and bytes agree. Do not overwrite divergent history or leave the
    // original inline payload without a retention root.
    let intact: bool = query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.memory_items i
            JOIN public.memory_revisions r ON r.item_id=i.id AND r.revision=i.revision
            WHERE i.id=$1::text::uuid AND i.revision=$2
              AND r.provider_code=i.provider_code AND r.resource_id=i.resource_id
              AND r.content_hash=i.content_hash AND (r.content=$3 OR (r.content IS NULL AND i.content IS NULL))
            FOR SHARE OF r)",
    ).bind(id).bind(revision).bind(source).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify the original catalogue description revision", &error))?;
    if intact { Ok(()) } else { Err("The retained catalogue description revision conflicts with the original body".into()) }
}

async fn publish(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, id: &str, revision: i32, content: &str, notes: &str,
) -> Result<(), String> {
    let changed = query(
        "WITH locations AS (
             SELECT string_agg(DISTINCT url, chr(10) ORDER BY url) FILTER(WHERE url<>'') AS paths
             FROM public.memory_urls WHERE memory_node_id=$1::text::uuid
         ), published AS (
             UPDATE public.memory_items
             SET resource_id=gen_random_uuid()::text, content=$3::text,
                 content_hash=encode(sha256(convert_to($3,'UTF8')),'hex'), size_bytes=octet_length($3),
                 search_text=concat_ws(chr(10),nullif($4::text,''),locations.paths),
                 metadata=metadata || '{\"catalogue_descriptor_cleanup_version\":1}'::jsonb,
                 revision=revision+1, lock_version=lock_version+1
             FROM locations WHERE id=$1::text::uuid AND revision=$2
             RETURNING memory_items.*
         )
         INSERT INTO public.memory_revisions(id,item_id,revision,provider_code,resource_id,content,
             content_hash,content_type,media_type,content_profile_version,title,filename,keywords,metadata)
         SELECT gen_random_uuid(),id,revision,provider_code,resource_id,content,content_hash,
             content_type,media_type,content_profile_version,title,metadata->>'memory_filename',keywords,metadata
         FROM published",
    ).bind(id).bind(revision).bind(content).bind(if content.is_empty() { "" } else { notes })
        .execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "publish the recovered catalogue notes and their revision", &error))?
        .rows_affected();
    if changed == 1 { Ok(()) } else { Err("The locked catalogue revision changed before publication".into()) }
}
