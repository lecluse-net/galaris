//! Live Topic reference used by transactions that attach a resource to a Topic.

use galaris_database::{Error, Postgres, Transaction, query_scalar};

/// Keep a valid Topic live through a referring write. The caller has already
/// authorized its operation and parsed the Topic UUID.
pub(crate) async fn lock_live(
    transaction: &mut Transaction<'_, Postgres>,
    topic: &str,
) -> Result<bool, Error> {
    query_scalar::<_, bool>(
        "SELECT true FROM public.topics WHERE id=$1::text::uuid AND deleted_at IS NULL FOR SHARE",
    )
    .bind(topic)
    .fetch_optional(&mut **transaction)
    .await
    .map(|result| result.is_some())
}
