use sqlx::PgConnection;

/// Read installation readiness without materializing the catalogue.
pub(crate) async fn has_configured_services(db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.services)")
        .fetch_one(db)
        .await
}
