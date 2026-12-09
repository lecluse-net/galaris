use sqlx::PgConnection;

/// Whether one non-deleted Agent exists in the actor's management scope.
/// A missing owner denotes a previously authorized global view.
pub(crate) async fn has_configured_agents(
    db: &mut PgConnection,
    owner: Option<i32>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.agents
                        WHERE deleted_at IS NULL AND ($1::integer IS NULL OR user_id = $1))",
    )
    .bind(owner)
    .fetch_one(db)
    .await
}
