//! Browser Topic references and catalogue projections.

use galaris_database::{Error, PgConnection, query_scalar};
use serde_json::Value;

pub const REFERENCES_ACCESS: &[&str] = &[
    "TASK_ACCESS", "TASK_EDIT", "TOPIC_ACCESS", "TOPIC_EDIT",
    "CONVERSATION_ACCESS", "CONVERSATION_CONTROL", "VOICE_HISTORY_ACCESS", "VOICE_HISTORY_CONTROL",
    "CHAT_ACCESS", "DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN",
    "MEMORY_ACCESS", "MEMORY_EDIT", "MEMORY_ADMIN", "DATASET_READ", "DATASET_EDIT", "DATASET_ADMIN",
];
pub const REFERENCES_LIMIT: usize = 500;

/// Badge metadata is globally visible with any of the referencing domains'
/// read permissions. It never loads analytics or linked resources.
pub async fn references(db: &mut PgConnection, ids: &[String]) -> Result<Vec<Value>, Error> {
    if ids.is_empty() { return Ok(Vec::new()); }
    query_scalar(
        "SELECT jsonb_build_object('id',id,'title',title) FROM public.topics
         WHERE id=ANY($1::text[]::uuid[]) AND deleted_at IS NULL
         ORDER BY title,id",
    ).bind(ids).fetch_all(db).await
}
