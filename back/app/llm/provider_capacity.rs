//! All personal ChatGPT connections compete for one pool of physical calls.
//! Lock and notification identities are shared with the legacy workers.
use sqlx::PgConnection;

pub(crate) async fn lock(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(5497933, 1)")
        .execute(db)
        .await?;
    Ok(())
}

pub(crate) async fn limit(db: &mut PgConnection) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT coalesce(
            (SELECT max_concurrent_calls FROM llm_chatgpt_settings WHERE id = 1),
            (SELECT max_concurrent_calls FROM llm_providers
              WHERE catalog_code = $1 AND deleted_at IS NULL
                AND max_concurrent_calls IS NOT NULL ORDER BY id LIMIT 1), 10)",
    )
    .bind(crate::modules::SUBSCRIPTION.code)
    .fetch_one(db)
    .await
}

pub(crate) async fn configure(db: &mut PgConnection, limit: i32) -> Result<(), sqlx::Error> {
    lock(db).await?;
    let changed = sqlx::query(
        "INSERT INTO llm_chatgpt_settings (id, max_concurrent_calls)
         VALUES (1,$1) ON CONFLICT (id) DO UPDATE
         SET max_concurrent_calls = excluded.max_concurrent_calls
         WHERE llm_chatgpt_settings.max_concurrent_calls IS DISTINCT FROM excluded.max_concurrent_calls",
    )
    .bind(limit)
    .execute(&mut *db)
    .await?.rows_affected();
    if changed == 0 {
        return Ok(());
    }
    sqlx::query("SELECT pg_notify('llm_provider_capacity', '0')")
        .execute(db)
        .await?;
    Ok(())
}
