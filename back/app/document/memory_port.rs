//! Memory owns projection, retention and search under the caller’s authority.
crate::execution_ports::execution_port! {
    types {
        type FileOrigin;
        #[cfg(target_os = "linux")]
        type CleanupRoots;
    }
    constants {
        #[cfg(all(test, target_os = "linux"))]
        const MODULE: crate::modules::Module;
    }
    sync {
        #[cfg(target_os = "linux")]
        fn protect_storage_orphan(
            db: &mut sqlx::PgConnection, id: uuid::Uuid,
        ) -> futures_util::future::BoxFuture<'_, Result<bool, sqlx::Error>>;
        #[cfg(target_os = "linux")]
        fn protect_document_cleanup(
            db: &mut sqlx::PgConnection, id: uuid::Uuid,
        ) -> futures_util::future::BoxFuture<'_, Result<bool, sqlx::Error>>;
    }
    async {
        async fn stage_document_structure(
            db: &mut sqlx::PgConnection, documents: &[uuid::Uuid], folders: &[uuid::Uuid],
        ) -> Result<(), sqlx::Error>;
        async fn enqueue_document_projection(
            pool: &sqlx::PgPool, document: uuid::Uuid,
        ) -> Result<(), sqlx::Error>;
        async fn enqueue_document_projections(
            pool: &sqlx::PgPool, documents: &[uuid::Uuid], goals: &[uuid::Uuid],
        ) -> Result<(), sqlx::Error>;
        async fn forget_resource_memories(
            db: &mut sqlx::PgConnection, urls: &[String], descendants: bool, user: i32,
        ) -> Result<(), sqlx::Error>;
        async fn file_search_allowed(
            tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, agent: i32, user: i32, work: Option<uuid::Uuid>,
        ) -> Result<bool, crate::app::inference::contracts::InferenceError>;
        async fn admit_file_search(
            tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, agent: i32, user: i32,
            origin: FileOrigin, input: &serde_json::Value,
        ) -> Result<(), crate::app::inference::contracts::InferenceError>;
        async fn authorize_files(
            tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, agent: i32, user: i32,
            origin: FileOrigin, uri: &str, page: &serde_json::Value,
        ) -> Result<(), crate::app::inference::contracts::InferenceError>;
        async fn file_search(
            tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, agent: i32, user: i32,
            origin: FileOrigin, input: &serde_json::Value, capabilities: &[&str],
        ) -> Result<String, crate::app::inference::contracts::InferenceError>;
        async fn ranked_files(
            tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, agent: i32, user: i32,
            origin: FileOrigin, input: &serde_json::Value, capabilities: &[&str],
            embedding: Option<(String, Vec<Vec<f64>>)>,
        ) -> Result<String, crate::app::inference::contracts::InferenceError>;
    }
}
