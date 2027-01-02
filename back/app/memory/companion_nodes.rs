use sqlx::PgConnection;
use uuid::Uuid;
use std::collections::BTreeSet;

/// Resolve the existing attachment pointers before creating missing companions.
pub async fn lock_attachment_nodes(
    db: &mut PgConnection,
    ids: &[Uuid],
) -> Result<BTreeSet<Uuid>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(BTreeSet::new());
    }
    let rows = sqlx::query_scalar(
        "SELECT id FROM public.memory_items
         WHERE id=ANY($1) AND node_kind='attachment' AND deleted_at IS NULL
         ORDER BY id FOR UPDATE",
    )
    .bind(ids)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}

pub async fn retire_folder_nodes(
    db: &mut PgConnection,
    user: i32,
    ids: &[Uuid],
) -> Result<(), sqlx::Error> {
    if !ids.is_empty() {
        sqlx::query(
            "UPDATE public.memory_items SET deleted_at=clock_timestamp()
             WHERE id=ANY($1) AND node_kind='folder' AND owner_user_id=$2 AND deleted_at IS NULL",
        )
        .bind(ids)
        .bind(user)
        .execute(db)
        .await?;
    }
    Ok(())
}
