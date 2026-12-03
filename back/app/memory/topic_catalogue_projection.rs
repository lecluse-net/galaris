//! Memory's live document-link contribution to a Topic catalogue page.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};

/// (Topic's Memory projection ID, Document ID, canonical title, filename).
pub type LinkedTopicDocument = (String, String, String, Option<String>);

/// Resolve the Memory links of the selected Topics. The caller passes the
/// projection IDs of active Topics and a consistent read-only snapshot as
/// used for the rest of the catalogue page. A linked node grants no access.
/// A live Topic may still refer to an archived projection; live edges and
/// their live, independently admitted targets are the catalogue contract.
pub async fn linked_topic_documents(
    db: &mut PgConnection,
    projection_ids: &[String],
    user: i32,
    agents: Option<&[i32]>,
    process_admin: bool,
) -> Result<Vec<LinkedTopicDocument>, Error> {
    if projection_ids.is_empty() {
        return Ok(Vec::new());
    }

    let candidates: Vec<String> = query_scalar(&format!(
        "SELECT DISTINCT link.target_item_id::text {LINKED_DOCUMENTS}"
    ))
    .bind(projection_ids)
    .fetch_all(&mut *db)
    .await?;
    if candidates.is_empty() {
        return Ok(Vec::new());
    }

    let readable = galaris_document::topic_catalogue::visible_workflow_document_ids(
        db,
        &candidates,
        user,
        agents,
        process_admin,
    )
    .await?;
    if readable.is_empty() {
        return Ok(Vec::new());
    }

    let readable: Vec<String> = readable.into_iter().collect();
    let rows = query(&format!(
        "SELECT linked.source_item_id::text, document.id::text, document.title, document.filename
         FROM (SELECT link.source_item_id, link.target_item_id {LINKED_DOCUMENTS}) linked
         JOIN public.documents document ON document.id = linked.target_item_id
           AND document.deleted_at IS NULL
         WHERE linked.target_item_id = ANY ($2::text[]::uuid[])
         ORDER BY linked.source_item_id, document.title, document.id"
    ))
    .bind(projection_ids)
    .bind(readable)
    .fetch_all(db)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok((
                row.try_get(0)?,
                row.try_get(1)?,
                row.try_get(2)?,
                row.try_get(3)?,
            ))
        })
        .collect()
}

const LINKED_DOCUMENTS: &str = "
    FROM public.memory_links link
    JOIN public.memory_items target ON target.id = link.target_item_id
      AND target.deleted_at IS NULL AND target.node_kind = 'document'
    WHERE link.source_item_id = ANY ($1::text[]::uuid[])
      AND link.relation_type = 'topic_contains'
      AND link.deleted_at IS NULL";

#[cfg(test)]
#[path = "topic_catalogue_projection_tests.rs"]
mod tests;
