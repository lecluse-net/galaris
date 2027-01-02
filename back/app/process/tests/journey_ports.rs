//! Test-only contracts for Process journeys through the assembled server.

pub(crate) mod managed {
    crate::execution_ports::execution_port! {
        types {
            type Create<'a>;
            type ManagedError;
        }
        constants {}
        sync {}
        async {
            async fn create(
                db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                root: &std::path::Path,
                input: Create<'_>,
            ) -> Result<String, ManagedError>;
        }
    }
}

pub(crate) mod process_directory {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {}
        async {
            async fn read(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                agent: i32,
                name: &str,
                args: serde_json::Map<String, serde_json::Value>,
            ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
        }
    }
}

// Process journeys exercise the real decisions and fixtures of each owner.
pub(crate) mod chat {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {}
        async {
            async fn exercise_decision(pool: &sqlx::PgPool, room: uuid::Uuid, id: uuid::Uuid, user: i32) -> ();
        }
    }
}

pub(crate) mod panels {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {
            fn panel_routes() -> axum::Router<crate::core::http::AppState>;
        }
        async {}
    }
}

pub(crate) mod choices {
    crate::execution_ports::execution_port! {
        types { type Participant; }
        constants {}
        sync {}
        async {}
    }
}

pub(crate) mod reminders {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {}
        async {
            async fn process(pool: &sqlx::PgPool, room: uuid::Uuid, role: i32) -> ();
        }
    }
}

pub(crate) mod authorization_read {
    crate::execution_ports::execution_port! {
        types { type Scope; }
        constants {}
        sync {}
        async {
            async fn answer(
                db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                encryption: Option<&crate::core::crypto::Encryption>,
                scope: Scope,
                actor: &crate::core::user::Actor,
                request_id: uuid::Uuid,
                approved: bool,
                remember: bool,
            ) -> Result<Option<bool>, crate::app::inference::contracts::InferenceError>;
        }
    }
}

pub(crate) mod skill {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {}
        async {
            async fn disable_shared_for_test(pool: &sqlx::PgPool, agent: i32) -> Result<(), sqlx::Error>;
        }
    }
}
