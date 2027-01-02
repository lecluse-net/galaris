//! Operations and evidence required by harnesses from the execution engine.

pub(crate) mod work {
    crate::execution_ports::execution_port! {
        types { type HarnessBlockers; }
        constants {}
        sync {}
        async {
            async fn harness_blockers(db: &mut sqlx::PgConnection, agent_id: i32)
                -> Result<HarnessBlockers, sqlx::Error>;
        }
    }

    #[cfg(test)]
    pub(crate) mod native_router {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn harness_control_routes() -> axum::Router<crate::core::http::AppState>;
            }
            async {}
        }
    }
}

pub(crate) mod principal {
    crate::execution_ports::execution_port! {
        types { type RuntimeIdentity; }
        constants {}
        sync {}
        async {
            async fn identity(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                agent: i32,
                key: Option<&crate::core::crypto::Encryption>,
            ) -> Result<RuntimeIdentity, sqlx::Error>;
        }
    }
}
