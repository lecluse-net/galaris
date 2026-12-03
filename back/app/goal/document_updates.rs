//! Persist the Goal concurrency effect of an edit to its tracking Document.

use galaris_database::{Error, PgConnection, query};

/// The tracking pointer is owned by Goal. This is called after an authorized
/// Document edit within its transaction, never as an independent edit grant.
pub async fn stage_tracking_change(
    db: &mut PgConnection,
    document: &str,
    user: i32,
) -> Result<(), Error> {
    query(
        "UPDATE public.goals SET revision=revision+1, updated_at=now(), updated_by=$2
         WHERE tracking_document_id=$1::text::uuid AND deleted_at IS NULL",
    )
    .bind(document)
    .bind(user)
    .execute(db)
    .await?;
    Ok(())
}
