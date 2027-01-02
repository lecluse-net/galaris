//! Operations and evidence required by memory from the execution engine.
crate::execution_ports::execution_port! {
    types {}
    constants {}
    sync {
        fn matches_memory_summary_input(
            actual: &serde_json::Value,
            expected: &serde_json::Value,
        ) -> bool;
    }
    async {
        async fn memory_summary_request(
            tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
            agent: i32,
            run_id: uuid::Uuid,
            transcript: &str,
            language: &str,
            subjects: &[(uuid::Uuid, String)],
            source: Vec<serde_json::Value>,
        ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
    }
}

pub(crate) mod work {
    crate::execution_ports::execution_port! {
        types {
            type MemoryCapture;
        }
        constants {}
        sync {}
        async {
            async fn memory_capture(
                db: &mut sqlx::PgConnection,
                work: uuid::Uuid,
            ) -> Result<Option<MemoryCapture>, sqlx::Error>;
        }
    }
}
