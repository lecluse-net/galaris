//! Work keeps its replacement and repair decisions in the caller's transaction.
crate::execution_ports::execution_port! {
    types {}
    constants {}
    sync {}
    async {
        async fn recover_creation(
            tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
            agent: i32,
            work: uuid::Uuid,
            operation: uuid::Uuid,
        ) -> Result<Option<(String, String)>, sqlx::Error>;
    }
}

pub(crate) mod native_input {
    crate::execution_ports::execution_port! {
        types { type Target; }
        constants {}
        sync {}
        async {
            async fn channel_enabled(
                db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
            ) -> Result<bool, sqlx::Error>;
            async fn text_target_for_snapshot(
                db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                room: uuid::Uuid,
                user: i32,
            ) -> Result<Option<Target>, sqlx::Error>;
            async fn target_enabled(
                db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                target: &Target,
            ) -> Result<bool, sqlx::Error>;
        }
    }
}
