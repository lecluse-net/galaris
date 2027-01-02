//! Operations and evidence required by chat from the execution engine.

pub(crate) mod analysis_read {
    #[cfg(test)]
    crate::execution_ports::execution_port! {
        types {
            type Permit;
        }
        constants {}
        sync {}
        async {
            async fn authorize(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                agent: i32,
                task: Option<(uuid::Uuid, i32)>,
            ) -> Result<Permit, crate::app::inference::contracts::InferenceError>;
            async fn cancel(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                before: &serde_json::Value,
            ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
            async fn cancel_snapshot(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                caller: i32,
                manager: i32,
                level: &str,
                args: &serde_json::Value,
            ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
            async fn drain_cancellations(pool: &sqlx::PgPool) -> Result<u64, sqlx::Error>;
        }
    }

    pub(crate) mod analyze {
        #[cfg(test)]
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn enqueue(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    args: &serde_json::Value,
                    before: &serde_json::Value,
                    work: Option<uuid::Uuid>,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn snapshot(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    args: &serde_json::Value,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn tick(
                    pool: &sqlx::PgPool,
                    store: &crate::app::inference::store::InferenceStore,
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            }
        }
    }
}

pub(crate) mod approval_checks {
    #[cfg(test)]
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {}
        async {
            async fn decide(
                ctx: &crate::app::chat::execution_port::execution::Context<'_>,
                run: uuid::Uuid,
                wait: uuid::Uuid,
                allow: bool,
            ) -> crate::app::chat::execution_port::execution::wire::Respond;
            async fn snapshot(
                ctx: &crate::app::chat::execution_port::execution::Context<'_>,
                run: uuid::Uuid,
            ) -> crate::app::chat::execution_port::execution::wire::Snapshot;
        }
    }
}

pub(crate) mod execution {
    #[cfg(test)]
    crate::execution_ports::execution_port! {
        types {
            type Context<'a>;
        }
        constants {}
        sync {}
        async {
            async fn command(
                ctx: &crate::app::chat::execution_port::execution::Context<'_>,
                request: crate::app::chat::execution_port::execution::wire::Command,
            ) -> Result<crate::app::chat::execution_port::execution::wire::Receipt, crate::app::chat::execution_port::execution::wire::Error>;
            async fn get(
                ctx: &crate::app::chat::execution_port::execution::Context<'_>,
                request: crate::app::chat::execution_port::execution::wire::Get,
            ) -> Result<crate::app::chat::execution_port::execution::wire::Snapshot, crate::app::chat::execution_port::execution::wire::Error>;
            async fn observe<'a>(
                ctx: &'a crate::app::chat::execution_port::execution::Context<'a>,
                request: crate::app::chat::execution_port::execution::wire::Observe,
            ) -> Result<futures_util::stream::BoxStream<'a, Result<crate::app::chat::execution_port::execution::wire::Event, crate::app::chat::execution_port::execution::wire::Error>>, crate::app::chat::execution_port::execution::wire::Error>;
            async fn respond(
                ctx: &crate::app::chat::execution_port::execution::Context<'_>,
                request: crate::app::chat::execution_port::execution::wire::Respond,
            ) -> Result<crate::app::chat::execution_port::execution::wire::Receipt, crate::app::chat::execution_port::execution::wire::Error>;
        }
    }

    pub(crate) mod catalogue {
        #[cfg(test)]
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn append_vnc(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    context: &crate::app::chat::mcp_port::native::Context,
                    key: &crate::core::crypto::Encryption,
                    model: Option<i32>,
                    list: &mut Vec<crate::app::chat::mcp_port::native::Definition>,
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            }
        }
    }

    pub(crate) mod wire {
        #[cfg(test)]
        crate::execution_ports::execution_port! {
            types {
                type Get;
                type Command;
                type Respond;
                type Observe;
                type Snapshot;
                type Receipt;
                type Event;
                type Error;
            }
            constants {}
            sync {}
            async {}
        }
    }
}

pub(crate) mod work {
    pub(crate) mod chat_admission {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn valid_source_text(value: &str) -> bool;
            }
            async {}
        }
    }

    pub(crate) mod execution {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn lock_chat_approval(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    room: uuid::Uuid,
                    interaction: uuid::Uuid,
                    reviewer: i32,
                ) -> Result<(), sqlx::Error>;
            }
        }
    }
}
