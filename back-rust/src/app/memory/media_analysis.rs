//! Private projection of an authorized analysis. The caller must revalidate
//! read access before both cache lookup and publication.
use super::topic_projection::{ManagedHtml, ProjectionError, persist_html};
use crate::core::editorial::{
    fragment::{Profile, normalize_fragment, parse_fragment},
    safe_text,
};
use serde_json::Value;
use sqlx::PgConnection;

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
        || text.len() > 400_000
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
        normalize_fragment(&raw, Profile::RichText, true).map_err(|_| ProjectionError::Conflict)?;
    let search = parse_fragment(&html, Profile::RichText, true)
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
