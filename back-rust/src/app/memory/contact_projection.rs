//! The private live Contact projection. Canonical contact bodies are never stored.

use serde_json::{Value, json};
use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

use crate::core::editorial::fragment::{Profile, parse_fragment};
use super::projection::{digest, fingerprint, snapshot_revision, stage_index};

pub(crate) struct ContactProjection<'a> {
    /// Only authenticated human edits carry an audit user.
    pub(crate) user: Option<i32>,
    pub(crate) agent: i32,
    pub(crate) id: Uuid,
    pub(crate) source_ref: &'a str,
    pub(crate) title: String,
    pub(crate) metadata: Value,
    /// Ephemeral canonical representation for the digest and text index only.
    pub(crate) html: String,
    pub(crate) keywords: Vec<String>,
}

/// The caller owns a transaction and has authorized the exact directory.
/// Store projection, search provenance and indexing intent together. No write
/// may address another Memory subtype, provider or owner.
pub(crate) async fn sync_contact_projection(
    db: &mut PgConnection,
    projection: ContactProjection<'_>,
    create: bool,
) -> Result<(), sqlx::Error> {
    let ContactProjection {
        user,
        agent,
        id,
        source_ref,
        title,
        metadata,
        html,
        keywords,
    } = projection;
    let search_text = parse_fragment(&html, Profile::RichText, true)
        .and_then(|document| document.visible_text())
        .map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
    let content_hash = digest(&html);
    let semantic = fingerprint(
        &content_hash,
        &title,
        &keywords,
        "text",
        "application/json",
        "",
    );
    let size = html.len() as i64;
    let (changed, needs_index) = if create {
        sqlx::query(
            "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,media_type,read_only,
             source_managed,managed_source_kind,managed_source_ref,metadata,content_hash,size_bytes,search_text,keywords,semantic_fingerprint,
             created_by,updated_by,title_is_projection)
             VALUES ($1,$2,$3,$4,'application/json',true,true,'messenger_contact',$5,$6,$7,$8,$9,$10,$11,$12,$12,true)",
        ).bind(id).bind(agent).bind(Uuid::new_v4().to_string()).bind(&title).bind(source_ref).bind(&metadata)
            .bind(&content_hash).bind(size).bind(&search_text).bind(Json(&keywords)).bind(&semantic).bind(user).execute(&mut *db).await?;
        (true, true)
    } else {
        let flags: Option<(bool,bool,bool,bool)> = sqlx::query_as(
            "SELECT (title,metadata,content_hash,keywords,media_type,content,read_only,content_type,content_profile_version)
                     IS DISTINCT FROM ($4,$5,$6,$7,'application/json'::varchar,NULL::text,true,'text'::varchar,NULL::int),
                    semantic_fingerprint IS DISTINCT FROM $8,
                    (content_hash,keywords) IS DISTINCT FROM ($6,$7),
                    $9::int IS NOT NULL AND updated_by IS DISTINCT FROM $9
             FROM public.memory_items WHERE id=$1 AND owner_agent_id=$2 AND managed_source_ref=$3
                AND deleted_at IS NULL AND source_managed AND managed_source_kind='messenger_contact'
                AND provider_code='native' FOR UPDATE",
        ).bind(id).bind(agent).bind(source_ref).bind(&title).bind(&metadata).bind(&content_hash).bind(Json(&keywords)).bind(&semantic)
          .bind(user).fetch_optional(&mut *db).await?;
        let (changed, needs_index, representation_changed, author_changed) =
            flags.ok_or(sqlx::Error::RowNotFound)?;
        if changed || needs_index || author_changed {
            // Python flushes the changed projection before its provenance,
            // then the new revision. Preserve its optimistic version sequence.
            sqlx::query("UPDATE public.memory_items SET title=$2,media_type='application/json',content_type='text',
                        content_profile_version=NULL,read_only=true,metadata=$3,content=NULL,content_hash=$4,
                        size_bytes=$5,search_text=$6,keywords=$7,semantic_fingerprint=$8,
                        updated_at=CASE WHEN $9 THEN now() ELSE updated_at END,updated_by=coalesce($11,updated_by),
                        lock_version=lock_version+CASE WHEN $10 THEN 2 ELSE 1 END,
                        revision=revision+CASE WHEN $10 THEN 1 ELSE 0 END WHERE id=$1")
                .bind(id).bind(&title).bind(&metadata).bind(&content_hash).bind(size).bind(&search_text)
                .bind(Json(&keywords)).bind(&semantic).bind(representation_changed).bind(changed).bind(user).execute(&mut *db).await?;
        }
        (changed, needs_index)
    };
    if changed {
        snapshot_revision(db, id, None).await?;
    }
    sqlx::query(
        "INSERT INTO public.memory_sources (id,item_id,source_kind,source_ref,excerpt,content_hash,metadata)
         SELECT $2,id,'messenger_contact',$3,left(search_text,8000),content_hash,
                (CASE WHEN $5 THEN metadata - 'memory_filename' ELSE metadata END) || $4::jsonb
         FROM public.memory_items WHERE id=$1
         ON CONFLICT (item_id,source_kind,source_ref) DO UPDATE
         SET excerpt=excluded.excerpt,content_hash=excluded.content_hash,metadata=excluded.metadata",
    ).bind(id).bind(Uuid::new_v4()).bind(source_ref).bind(json!({"managed_projection":true}))
        .bind(create).execute(&mut *db).await?;
    if needs_index {
        stage_index(db, id, &semantic).await?;
    }
    if changed {
        super::realtime::projection_updated(db, id).await?;
    }
    Ok(())
}

/// Python first flushes the merged directory metadata, then projects the
/// surviving identities. A metadata-only merge does not create a revision.
pub(crate) async fn stage_merged_metadata(
    db: &mut PgConnection,
    agent: i32,
    id: Uuid,
    user: Option<i32>,
    metadata: &Value,
) -> Result<(), sqlx::Error> {
    sqlx::query_scalar::<_, Uuid>(
        "UPDATE public.memory_items SET metadata=$3,lock_version=lock_version+1,updated_by=coalesce($4,updated_by)
         WHERE id=$1 AND owner_agent_id=$2 AND provider_code='native' AND source_managed
           AND managed_source_kind='messenger_contact' AND deleted_at IS NULL RETURNING id",
    ).bind(id).bind(agent).bind(metadata).bind(user).fetch_one(db).await?;
    Ok(())
}

/// Retire the duplicate after its live connections have been moved. A legacy
/// binary-backed contact must first run the live-contact Storage conversion.
/// No binary locator is discarded on this path.
pub(crate) async fn retire_merged_contact(
    db: &mut PgConnection,
    agent: i32,
    id: Uuid,
    survivor: Uuid,
    user: Option<i32>,
) -> Result<bool, sqlx::Error> {
    let eligible = sqlx::query_scalar::<_, bool>(
        "SELECT content IS NULL AND media_type='application/json' AND file_sha256 IS NULL
                AND NOT (metadata ?| ARRAY['document_attachments','retained_document_attachments','content_images'])
                AND NOT EXISTS (SELECT FROM public.memory_revisions rev WHERE rev.item_id=item.id
                                AND (rev.provider_code<>'native' OR rev.media_type<>'application/json' OR rev.content IS NOT NULL))
         FROM public.memory_items item WHERE id=$1 AND owner_agent_id=$2 AND provider_code='native'
           AND source_managed AND managed_source_kind='messenger_contact' AND deleted_at IS NULL FOR UPDATE",
    ).bind(id).bind(agent).fetch_optional(&mut *db).await?.unwrap_or(false);
    if !eligible {
        return Ok(false);
    }
    let original_hash: String =
        sqlx::query_scalar("SELECT content_hash FROM public.memory_items WHERE id=$1")
            .bind(id)
            .fetch_one(&mut *db)
            .await?;
    sqlx::query("UPDATE public.memory_candidates SET title='Forgotten memory',content='[forgotten]',keywords='[]'::jsonb,
                  status='rejected',metadata=$2 WHERE target_item_id=$1")
        .bind(id).bind(json!({"forget_kind":"retention","forgotten_content_hash":original_hash})).execute(&mut *db).await?;
    for query in [
        "DELETE FROM public.memory_embedding_chunks WHERE item_id=$1",
        "DELETE FROM public.memory_embedding_manifests WHERE item_id=$1",
        "DELETE FROM public.memory_sources WHERE item_id=$1",
        "DELETE FROM public.memory_revisions WHERE item_id=$1",
        "DELETE FROM public.memory_usages WHERE item_id=$1",
        "UPDATE public.memory_findings SET status='obsolete',resolved_at=now(),details='{}'::jsonb
         WHERE (primary_item_id=$1 OR related_item_id=$1) AND status='pending'",
    ] {
        sqlx::query(query).bind(id).execute(&mut *db).await?;
    }
    sqlx::query(
        "UPDATE public.memory_items SET deleted_at=now(),deleted_by=$3,lock_version=lock_version+1,
             title='Forgotten memory',search_text='',content_hash=$2,
             semantic_fingerprint='',content='',size_bytes=0,keywords='[]'::jsonb,metadata='{}'::jsonb,
             primary_url=NULL,resource_id='forgotten',source_managed=false,managed_source_kind=NULL,managed_source_ref=NULL
         WHERE id=$1",
    ).bind(id).bind(digest("")).bind(user).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.memory_urls WHERE memory_node_id=$1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    super::realtime::contact_merged(db, id, survivor).await?;
    Ok(true)
}
