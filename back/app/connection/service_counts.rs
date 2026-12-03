//! Connection-owned inventory totals without reading any account settings.

use std::collections::BTreeMap;

use galaris_database::{Error, PgConnection, Row, query};

/// Count active and inactive connections, as the Services management list does.
pub async fn by_service(
    connection: &mut PgConnection,
    services: &[i32],
) -> Result<BTreeMap<i32, i64>, Error> {
    if services.is_empty() {
        return Ok(BTreeMap::new());
    }
    query(
        "SELECT service_id, count(*) AS total FROM public.connections
         WHERE service_id=ANY($1) GROUP BY service_id",
    )
    .bind(services)
    .fetch_all(connection)
    .await?
    .into_iter()
    .map(|row| Ok((row.try_get("service_id")?, row.try_get("total")?)))
    .collect()
}
