//! Operations and evidence required by lab from the execution engine.

pub(crate) mod work {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {
            fn planner_evaluation_prompt(base: &str, depth: u64, leaves: u64, clarify: bool) -> String;
        }
        async {
            async fn lock_execution_evidence(
                db: &mut sqlx::PgConnection,
                id: uuid::Uuid,
                manager: Option<i32>,
            ) -> Result<Option<serde_json::Value>, sqlx::Error>;
        }
    }

    pub(crate) mod result_content {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn hydrate(
                    db: &mut sqlx::PgConnection,
                    work: uuid::Uuid,
                    projection: &mut serde_json::Value,
                ) -> Result<(), sqlx::Error>;
                async fn hydrate_works(
                    db: &mut sqlx::PgConnection,
                    works: &mut [(uuid::Uuid, &mut serde_json::Value)],
                ) -> Result<(), sqlx::Error>;
            }
        }
    }
}
