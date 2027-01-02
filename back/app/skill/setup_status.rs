use sqlx::PgConnection;

/// Read the installation catalogue without treating private packages as shared ones.
pub async fn has_configured_skills(db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.skills WHERE deleted_at IS NULL AND owner_agent_id IS NULL)",
    )
    .fetch_one(db)
    .await
}
