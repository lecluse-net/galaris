//! Project only committed domain decisions. Never submit the choice again:
//! the caller may already have resumed the operation or recorded its receipt.
use super::{Tx, Uuid};

pub(crate) async fn sync_authorizations(
    tx: &mut Tx<'_>,
    request: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    let prompts =
        sqlx::query_as::<_, (Option<String>, Option<String>)>(include_str!("reconciliation.sql"))
            .bind(request)
            .fetch_all(&mut **tx)
            .await?;
    super::super::notify_prompt_updates(tx, &prompts).await
}
