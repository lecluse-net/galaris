//! Revision snapshots and durable indexing intents shared by Memory writers.

use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

const INDEX_VERSION: u8 = 6;

pub(super) fn digest(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

pub(super) fn fingerprint(
    content_hash: &str,
    title: &str,
    keywords: &[String],
    content_type: &str,
    media_type: &str,
    summary_hash: &str,
) -> String {
    // Same compact, sorted UTF-8 byte sequence as semantic_fingerprint_values.
    digest(
        &json!({
            "content_hash": content_hash,
            "content_type": content_type,
            "keywords": keywords.iter().map(|value| strip(value)).collect::<Vec<_>>(),
            "media_type": media_type,
            "summary_hash": summary_hash,
            "title": strip(title),
            "version": INDEX_VERSION,
        })
        .to_string(),
    )
}

pub(super) fn strip(text: &str) -> &str {
    text.trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch))
}

/// Caller owns admission and the transaction locking or inserting the item.
pub(super) async fn snapshot_revision(
    db: &mut PgConnection,
    item: Uuid,
    author_agent_id: Option<i32>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.memory_revisions
           (id,item_id,revision,provider_code,resource_id,content,content_hash,content_type,
            media_type,content_profile_version,filename,title,keywords,metadata,temporal,author_agent_id)
         SELECT $2,id,revision,provider_code,resource_id,content,content_hash,content_type,
                media_type,content_profile_version,metadata->>'memory_filename',title,keywords,metadata,temporal,$3
         FROM public.memory_items WHERE id=$1",
    )
    .bind(item)
    .bind(Uuid::new_v4())
    .bind(author_agent_id)
    .execute(db)
    .await?;
    Ok(())
}

/// Stage the existing asynchronous contract without requiring an active model.
pub(super) async fn stage_index(
    db: &mut PgConnection,
    item: Uuid,
    fingerprint: &str,
) -> Result<(), sqlx::Error> {
    let nonce = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.memory_automation_jobs (id,kind,idempotency_key,payload)
         VALUES($1,'semantic_index',$2,$3)",
    )
    .bind(nonce)
    .bind(digest(&format!(
        "semantic_index:{item}:{fingerprint}:{nonce}"
    )))
    .bind(json!({"item_id":item,"source_fingerprint":fingerprint}))
    .execute(db)
    .await?;
    Ok(())
}
