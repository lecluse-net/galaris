//! Operations and evidence required by file_share from the execution engine.

pub(crate) mod work {
    pub(crate) mod resources {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn authorize_observation(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    ids: &[uuid::Uuid],
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                async fn fetch(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    id: uuid::Uuid,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn list(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    offset: i64,
                    limit: i64,
                ) -> Result<Vec<serde_json::Value>, crate::app::inference::contracts::InferenceError>;
                async fn matching(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    query: &str,
                    offset: i64,
                    limit: i64,
                ) -> Result<Vec<serde_json::Value>, crate::app::inference::contracts::InferenceError>;
            }
        }
    }
}
