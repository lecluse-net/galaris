//! Propagate the Service label to its existing managed catalogue roots.
//! Only the generated title changes. Manual content and previous revisions
//! continue to reference their original immutable storage.
use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

use super::{
    projection::{fingerprint, snapshot_revision, stage_index, strip},
    realtime,
};

#[derive(sqlx::FromRow)]
struct Root {
    id: Uuid,
    title: String,
    manual: bool,
    uri: String,
    code: String,
    label: String,
    keywords: Json<Vec<String>>,
    content_hash: String,
    content_type: String,
    media_type: String,
}

pub(crate) async fn reconcile_service_root_titles(
    db: &mut PgConnection,
    service: i32,
) -> Result<(), sqlx::Error> {
    let mut cursor: Option<Uuid> = None;
    loop {
        let roots = sqlx::query_as::<_, Root>(
            r#"SELECT m.id,m.title,m.keywords,m.content_hash,m.content_type,m.media_type,
                      m.metadata @> '{"catalogue_manual_title":true}' AS manual,e.uri,s.code,s.label
               FROM public.services s
               JOIN public.connections c ON s.id=c.service_id
               JOIN public.file_catalog_entries e ON e.connection_id=c.id AND e.agent_id=c.agent_id
               JOIN public.memory_urls u ON u.id=e.memory_url_id
               JOIN public.memory_items m ON m.id=u.memory_node_id AND m.owner_agent_id=e.agent_id
               WHERE s.id=$1 AND e.present AND e.uri ~* '^[a-z][a-z0-9+.-]*:///?$'
                 AND m.node_kind='directory' AND m.managed_source_kind='file_catalogue'
                 AND m.managed_source_ref=CASE WHEN e.generation=1 THEN e.id::text
                     ELSE e.id::text||':generation:'||e.generation::text END
                 AND m.deleted_at IS NULL AND ($2::uuid IS NULL OR m.id>$2)
               ORDER BY m.id LIMIT 100 FOR UPDATE OF m"#,
        )
        .bind(service)
        .bind(cursor)
        .fetch_all(&mut *db)
        .await?;
        if roots.is_empty() {
            return Ok(());
        }
        for root in roots {
            cursor = Some(root.id);
            let placeholder = matches!(strip(&root.title), "" | "." | "/");
            if root.manual && !placeholder {
                continue;
            }
            let scheme = root
                .uri
                .split_once(':')
                .map(|(scheme, _)| scheme)
                .unwrap_or_default();
            let title = if scheme == root.code && !matches!(strip(&root.label), "" | "." | "/") {
                strip(&root.label).to_owned()
            } else {
                format!("{scheme}://")
            };
            if title == root.title {
                continue;
            }
            let semantic = fingerprint(
                &root.content_hash,
                &title,
                &root.keywords.0,
                &root.content_type,
                &root.media_type,
                "",
            );
            sqlx::query(
                "UPDATE public.memory_items SET title=$2,semantic_fingerprint=$3,
                        revision=revision+1,lock_version=lock_version+1,updated_at=clock_timestamp(),
                        metadata=CASE WHEN $4 THEN metadata-'catalogue_manual_title' ELSE metadata END
                 WHERE id=$1")
                .bind(root.id).bind(title).bind(&semantic).bind(placeholder)
                .execute(&mut *db).await?;
            snapshot_revision(db, root.id, None).await?;
            stage_index(db, root.id, &semantic).await?;
            realtime::projection_updated(db, root.id).await?;
        }
    }
}
