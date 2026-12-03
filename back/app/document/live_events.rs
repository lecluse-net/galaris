//! Committed attachment changes use the same live audience as Document events.

use galaris_database::{Error, PgConnection, query, query_scalar};
use serde_json::{Value, json};

/// Run inside the single transaction publishing the attachment manifest.
/// PostgreSQL drops this notification if its owning transaction rolls back.
pub async fn queue_update(connection: &mut PgConnection, document: &str) -> Result<(), Error> {
    query("SELECT pg_notify('galaris_document_update', $1::text::uuid::text)")
        .bind(document)
        .execute(connection)
        .await?;
    Ok(())
}

/// Personal classification is visible only to the same human after commit.
/// Chunk oversize tag lists so no NOTIFY exceeds PostgreSQL's payload bound.
pub async fn queue_classification(
    db: &mut PgConnection,
    user: i32,
    document_ids: &[String],
    tag_ids: &[String],
    tags_changed: bool,
    list_changed: bool,
) -> Result<(), Error> {
    for tags in tag_ids
        .chunks(120)
        .chain(tag_ids.is_empty().then_some(&[][..]))
    {
        let payload = json!({"user_id":user,"document_ids":document_ids,"tag_ids":tags,
                             "tags_changed":tags_changed,"list_changed":list_changed});
        query("SELECT pg_notify('galaris_document_update',$1)")
            .bind(format!("classification-v1:{payload}"))
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}

/// Project the live public event only to authorized recipients. The caller
/// checks the session and Document privilege under the signed active role.
/// Data, legacy aliases and Process do not use the attachment upload route.
pub async fn project_update(
    connection: &mut PgConnection,
    user: i32,
    privileges: &[String],
    document: &str,
) -> Result<Option<Value>, Error> {
    query_scalar(
        "SELECT jsonb_build_object(
            'id', d.id, 'node_kind', 'document', 'owner_agent_id', d.owner_agent_id,
            'owner_user_id', d.owner_user_id, 'revision', d.revision,
            'lock_version', d.lock_version, 'media_type', d.media_type,
            'content_profile', CASE WHEN d.deletion_protected THEN 'rich-text' ELSE 'document' END,
            'content_profile_version', d.content_profile_version)
         FROM public.documents d
         JOIN public.share_configs s ON s.id = d.share_id AND s.resource_kind = 'document'
         WHERE d.id = $1::text::uuid AND d.deleted_at IS NULL
           AND s.deleted_at IS NULL
           AND d.document_format NOT IN ('data', 'dataset', 'process')
           AND NOT EXISTS (SELECT FROM public.dataset_aliases a WHERE a.legacy_document_id = d.id)
           AND EXISTS (SELECT FROM public.users u WHERE u.id = $2 AND u.is_active)
           AND (
               d.owner_user_id = $2 OR s.global_access > 0
               OR EXISTS (SELECT FROM public.share_grants g WHERE g.share_id = s.id AND g.user_id = $2)
               OR EXISTS (
                   SELECT FROM public.team_users m
                   JOIN public.agent_groups t ON t.id = m.team_id AND t.deleted_at IS NULL
                   WHERE m.user_id = $2 AND (
                       EXISTS (SELECT FROM public.share_grants g WHERE g.share_id = s.id AND g.team_id = t.id)
                       OR (s.group_access > 0 AND (
                           EXISTS (SELECT FROM public.team_users o WHERE o.team_id = t.id AND o.user_id = d.owner_user_id)
                           OR EXISTS (SELECT FROM public.agent_teams o WHERE o.team_id = t.id AND o.agent_id = d.owner_agent_id)
                       ))
                   )
               )
               OR CASE WHEN $3::boolean THEN
                   d.owner_agent_id IS NOT NULL OR s.group_access > 0
                   OR EXISTS (
                       SELECT FROM public.share_grants g
                       WHERE g.share_id = s.id AND (g.agent_id IS NOT NULL OR g.team_id IS NOT NULL)
                   )
               ELSE EXISTS (
                   SELECT FROM public.agents a
                   WHERE a.user_id = $2 AND a.deleted_at IS NULL AND (
                       a.id = d.owner_agent_id
                       OR EXISTS (SELECT FROM public.share_grants g WHERE g.share_id = s.id AND g.agent_id = a.id)
                       OR EXISTS (
                           SELECT FROM public.agent_teams m
                           JOIN public.agent_groups t ON t.id = m.team_id AND t.deleted_at IS NULL
                           WHERE m.agent_id = a.id AND (
                               EXISTS (SELECT FROM public.share_grants g WHERE g.share_id = s.id AND g.team_id = t.id)
                               OR (s.group_access > 0 AND (
                                   EXISTS (SELECT FROM public.team_users o WHERE o.team_id = t.id AND o.user_id = d.owner_user_id)
                                   OR EXISTS (SELECT FROM public.agent_teams o WHERE o.team_id = t.id AND o.agent_id = d.owner_agent_id)
                               ))
                           )
                       )
                   )
               ) END
           )",
    )
    .bind(document)
    .bind(user)
    .bind(privileges.iter().any(|code| code == "AGENT_MANAGE_ALL"))
    .fetch_optional(connection)
    .await
}
