use sqlx::PgConnection;

/// Retire pending authority when the owner has fenced its source. The caller
/// holds the source locks and supplies its exact, server-derived context keys.
/// Already dispatched or terminal actions keep their audit trail.
pub(crate) async fn revoke_contexts_in(
    db: &mut PgConnection,
    agent: i32,
    contexts: &[String],
) -> Result<u64, sqlx::Error> {
    if contexts.is_empty() {
        return Ok(0);
    }
    sqlx::query("UPDATE public.runtime_run_grants SET active=false WHERE agent_id=$1 AND context_key=ANY($2) AND active")
        .bind(agent).bind(contexts).execute(&mut *db).await?;
    let rows = sqlx::query(
        "WITH eligible AS MATERIALIZED (
           SELECT id FROM public.service_action_authorizations
           WHERE agent_id=$1 AND context_key=ANY($2) AND status IN ('pending','approved')
           ORDER BY id FOR UPDATE
         )
         UPDATE public.service_action_authorizations a
         SET status='invalidated', encrypted_arguments=NULL, notification_due_at=NULL,
             wake_due_at=statement_timestamp(), finished_at=statement_timestamp()
         FROM eligible WHERE a.id=eligible.id",
    )
    .bind(agent)
    .bind(contexts)
    .execute(&mut *db)
    .await?;
    if rows.rows_affected() != 0 {
        super::authorization_read::notifications::changed(db).await?;
    }
    Ok(rows.rows_affected())
}
