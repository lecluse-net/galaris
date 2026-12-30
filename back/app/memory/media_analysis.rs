//! Private projection of an authorized analysis. The caller must revalidate
//! read access before both cache lookup and publication.
use super::topic_projection::{ManagedHtml, ProjectionError, persist_html};
use crate::core::editorial::fragment::{Profile, normalize_fragment, parse_fragment};
use crate::core::util::safe_text;
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

/// The caller holds the active Document attachment and its owner locks.
/// A split transaction here would allow a removed reference to be revived.
pub(crate) async fn describe_attachment(
    db: &mut PgConnection,
    item: Uuid,
    revision: i32,
    agent: Option<i32>,
    user: Option<i32>,
    text: &str,
) -> Result<bool, sqlx::Error> {
    if text.trim().is_empty() || !safe_text(text) {
        return Ok(false);
    }
    let previous = sqlx::query_scalar::<_, String>(
        "SELECT content_hash FROM public.memory_items WHERE id=$1 AND revision=$2
         AND owner_agent_id IS NOT DISTINCT FROM $3 AND owner_user_id IS NOT DISTINCT FROM $4
         AND node_kind='attachment' AND source_managed AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(item)
    .bind(revision)
    .bind(agent)
    .bind(user)
    .fetch_optional(&mut *db)
    .await?;
    let Some(previous) = previous else {
        return Ok(false);
    };
    let content = text
        .lines()
        .map(|line| {
            format!(
                "<p>{}</p>",
                crate::core::editorial::fragment::escape_text(line)
            )
        })
        .collect::<String>();
    let hash = super::projection::digest(&content);
    if previous != hash {
        sqlx::query(
            "UPDATE public.memory_items SET provider_code='native',resource_id=gen_random_uuid()::text,
               content=$2,content_hash=$3,size_bytes=$4,search_text=$5,
               content_type='text',media_type='text/html',content_profile_version=1,
               revision=revision+1,lock_version=lock_version+1,updated_at=clock_timestamp()
             WHERE id=$1",
        )
        .bind(item)
        .bind(&content)
        .bind(hash)
        .bind(content.len() as i64)
        .bind(text)
        .execute(&mut *db)
        .await?;
        super::projection::snapshot_revision(db, item, None).await?;
        super::refresh_indexes(db, &[item]).await?;
        super::realtime::projection_updated(db, item).await?;
    }
    Ok(true)
}

pub(crate) async fn read(
    db: &mut PgConnection,
    agent: i32,
    key: &str,
    operation: &str,
    sources: &Value,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT metadata->>'result' FROM public.memory_items
       WHERE owner_agent_id=$1 AND managed_source_kind='media_analysis'
       AND managed_source_ref=$2 AND metadata->>'operation'=$3 AND metadata->'sources'=$4
       AND jsonb_typeof(metadata->'result')='string'
       AND node_kind='memory' AND deleted_at IS NULL AND source_managed AND read_only
       AND owner_user_id IS NULL AND topic_id IS NULL AND provider_code='native' FOR SHARE",
    )
    .bind(agent)
    .bind(key)
    .bind(operation)
    .bind(sources)
    .fetch_optional(db)
    .await
}

pub(crate) async fn publish(
    db: &mut PgConnection,
    agent: i32,
    key: &str,
    title: &str,
    text: &str,
    metadata: Value,
) -> Result<(), ProjectionError> {
    let title = title.trim().chars().take(500).collect::<String>();
    if text.trim().is_empty()
        || !safe_text(&title)
        || !safe_text(text)
        || !safe_text(&metadata.to_string())
    {
        return Err(ProjectionError::Conflict);
    }
    let raw = text
        .split('\n')
        .map(|s| {
            format!(
                "<p>{}</p>",
                s.replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
            )
        })
        .collect::<String>();
    let html =
        normalize_fragment(&raw, Profile::RichText).map_err(|_| ProjectionError::Conflict)?;
    let search = parse_fragment(&html, Profile::RichText)
        .and_then(|v| v.visible_text())
        .map_err(|_| ProjectionError::Conflict)?;
    persist_html(
        db,
        ManagedHtml {
            kind: "media_analysis",
            reference: key,
            owner: Some(agent),
            author: None,
            topic: None,
            current: None,
            title: &title,
            html: &html,
            search_text: &search,
            keywords: &[],
            metadata,
            filename: String::new(),
        },
    )
    .await?;
    super::realtime::invalidate_agent(db, agent).await?;
    Ok(())
}
