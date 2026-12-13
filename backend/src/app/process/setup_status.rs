use sqlx::PgConnection;

/// Whether one non-deleted definition belongs to this management scope.
/// Definitions without an assigned Agent are counted for every manager.
pub(crate) async fn has_configured_processes(
    db: &mut PgConnection,
    owner: Option<i32>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT FROM public.process_definitions process
            WHERE process.deleted_at IS NULL
              AND ($1::integer IS NULL OR process.agent_id IS NULL OR EXISTS(
                SELECT FROM public.agents agent WHERE agent.id = process.agent_id
                  AND agent.user_id = $1 AND agent.deleted_at IS NULL
              ))
        )",
    )
    .bind(owner)
    .fetch_one(db)
    .await
}
