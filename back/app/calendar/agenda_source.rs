//! Memory evaluates the visible sources in the calendar transaction.
crate::execution_ports::execution_port! {
    types {}
    constants {}
    sync {}
    async {
        async fn agenda_sources_visible(
            db: &mut sqlx::PgConnection, key: &crate::core::crypto::Encryption,
            agent: i32, ids: &std::collections::BTreeSet<uuid::Uuid>,
        ) -> Result<bool, sqlx::Error>;
        async fn agenda(
            db: &mut sqlx::PgConnection, key: &crate::core::crypto::Encryption,
            agent: i32, start: chrono::DateTime<chrono::Utc>, end: chrono::DateTime<chrono::Utc>,
        ) -> Result<(Vec<serde_json::Value>, bool), sqlx::Error>;
    }
}
