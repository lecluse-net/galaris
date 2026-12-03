//! Read bytes from the locked Memory item, its history, or its native legacy file.

use galaris_database::{PgRow, Postgres, Row, Settings, Transaction, query_scalar};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_storage::legacy_read::{native_resource_id, read_native_text};

pub(super) async fn read_body(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, id: &str, row: &PgRow,
) -> Result<String, String> {
    if row.get::<&str, _>("provider_code") != "native" {
        return Err("The Memory text is not owned by native storage".into());
    }
    let pointer: &str = row.get("resource_id");
    let storage_id = native_resource_id(pointer)?;
    if let Some(content) = row.get::<Option<String>, _>("content") {
        return Ok(content);
    }
    // A previous inline lift can already have retained the same opaque source
    // in the history of this item. Never borrow bytes owned by another node.
    let history: Vec<String> = query_scalar(
        "SELECT DISTINCT content FROM public.memory_revisions
         WHERE item_id=$1::text::uuid AND provider_code='native' AND resource_id=$2 AND content IS NOT NULL
         LIMIT 2",
    ).bind(id).bind(pointer).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "resolve the original Memory text", &error))?;
    match history.as_slice() {
        [] => read_native_text(&storage_id),
        [content] => Ok(content.clone()),
        _ => Err("The original Memory text has contradictory historical bytes".into()),
    }
}
