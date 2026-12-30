//! Direct human visibility for Memory nodes backed by Document resources.

use sqlx::PgConnection;
use uuid::Uuid;

/// The caller checks the Memory privilege and supplies the active role's
/// PROCESS_ADMIN flag. Only the Document itself can be writable. A manager
/// must explicitly select an Agent to use any of that Agent's grants.
pub(crate) async fn human_memory_access(
    db: &mut PgConnection,
    user: i32,
    process_admin: bool,
    id: Uuid,
) -> Result<Option<bool>, sqlx::Error> {
    let sql = format!(
        "WITH item AS (
             SELECT m.id, m.node_kind
             FROM public.memory_items m
             JOIN public.users u ON u.id=$2 AND u.is_active
             WHERE m.id=$1 AND m.deleted_at IS NULL
         ), targets AS (
             SELECT id, true AS direct FROM item WHERE node_kind='document'
             UNION ALL
             SELECT a.document_id, false FROM item
             JOIN public.document_attachments a ON a.memory_item_id=item.id AND a.active
             WHERE item.node_kind='attachment'
               AND (NOT EXISTS (SELECT FROM public.files f WHERE f.id=a.id)
                    OR EXISTS (SELECT FROM public.file_user_access rights
                               WHERE rights.user_id=$2 AND rights.file_id=a.id AND rights.in_document))
         ), candidate AS (
             SELECT d.id, d.document_format, d.owner_user_id, d.owner_agent_id,
                    d.share_id, d.read_only, s.global_access, s.group_access, t.direct,
                    d.document_format='process'
                      AND NOT EXISTS (SELECT FROM public.agents a WHERE a.id=d.owner_agent_id AND a.deleted_at IS NULL)
                      AND NOT EXISTS (SELECT FROM public.users u WHERE u.id=d.owner_user_id AND u.is_active)
                      AS orphan_process
             FROM targets t JOIN public.documents d ON d.id=t.id
             JOIN public.share_configs s ON s.id=d.share_id AND s.resource_kind='document'
             WHERE d.deleted_at IS NULL AND s.deleted_at IS NULL
         )
         SELECT candidate.direct AND acl.can_write FROM candidate
         JOIN LATERAL ({}) acl ON acl.allowed
         UNION ALL
         SELECT false FROM item
         JOIN public.document_tags tag ON tag.memory_item_id=item.id
         WHERE item.node_kind='folder' AND tag.user_id=$2 AND tag.deleted_at IS NULL
         LIMIT 1",
        super::live_acl::candidate_subquery()
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(user)
        .bind(None::<i32>)
        .bind(process_admin)
        .bind(false)
        .bind(false)
        .fetch_optional(db)
        .await
}
