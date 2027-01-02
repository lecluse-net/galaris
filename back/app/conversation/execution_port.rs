//! Operations and evidence required by conversation from the execution engine.

pub(crate) mod checkpoint {
    crate::execution_ports::execution_port! {
        types {
            type Checkpoint;
        }
        constants {}
        sync {}
        async {}
    }

    pub(crate) mod effects {
        crate::execution_ports::execution_port! {
            types {
                type EffectCall;
                type EffectJournal;
                type EffectPolicy;
                type Receipt;
                type Recovery<'a>;
            }
            constants {}
            sync {}
            async {}
        }
    }
}

pub(crate) mod claude {
    pub(crate) use crate::app::inference::embedded_requests::ToolExchange;
    crate::execution_ports::execution_port! {
        types {
            type ApprovalReceipt;
            type PendingToolSession;
            type SessionReceipt;
            type SteeringSignal;
            type TextSession;
            type ToolContinuation;
            type ToolDecision<'a>;
        }
        constants {}
        sync {}
        async {}
    }
}

pub(crate) mod claude_execution {
    crate::execution_ports::execution_port! {
        types {
            type ClaudeExecution;
        }
        constants {}
        sync {}
        async {}
    }
}

pub(crate) mod events {
    pub(crate) use crate::app::inference::contracts::AgentAttempt;
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {
            fn redacted_failure(
                result: &crate::app::inference::contracts::AIResult,
                reason: crate::app::inference::contracts::InferenceError,
            ) -> crate::app::inference::contracts::AIResult;
        }
        async {}
    }
}

pub(crate) mod execution {
    pub(crate) use crate::app::inference::store::managed;
    crate::execution_ports::execution_port! {
        types {
            #[cfg(test)]
            type Context<'a>;
        }
        constants {}
        sync {}
        async {
            #[cfg(test)]
            async fn get(
                ctx: &crate::app::conversation::execution_port::execution::Context<'_>,
                request: crate::app::conversation::execution_port::execution::wire::Get,
            ) -> Result<crate::app::conversation::execution_port::execution::wire::Snapshot, crate::app::conversation::execution_port::execution::wire::Error>;
            async fn submit(
                store: &crate::app::inference::store::InferenceStore,
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                run: uuid::Uuid,
                payload: &serde_json::Value,
                authority: &crate::app::inference::store::InferenceAuthority,
                deadline: Option<chrono::DateTime<chrono::Utc>>,
                dispatch: serde_json::Value,
            ) -> Result<uuid::Uuid, crate::app::inference::store::StoreError>;
        }
    }

    pub(crate) mod wire {
        #[cfg(test)]
        crate::execution_ports::execution_port! {
            types {
                type Get;
                type Snapshot;
                type Error;
            }
            constants {}
            sync {}
            async {}
        }
    }
}

pub(crate) mod scheduler {
    #[cfg(test)]
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {}
        async {
            async fn serve(
                pool: sqlx::PgPool,
                encryption: Option<std::sync::Arc<crate::core::crypto::Encryption>>,
                shutdown: tokio_util::sync::CancellationToken,
            ) -> ();
        }
    }
}

pub(crate) mod work {
    crate::execution_ports::execution_port! {
        types {
            type LaunchError;
        }
        constants {}
        sync {}
        async {
            async fn round_timings(
                db: &mut sqlx::PgConnection,
                round: uuid::Uuid,
                agent: i32,
                calls: &[uuid::Uuid],
            ) -> Result<(serde_json::Value, Vec<serde_json::Value>), sqlx::Error>;
        }
    }

    pub(crate) mod chat_admission {
        crate::execution_ports::execution_port! {
            types {
                type AcceptedChatWork<'a>;
                type PreparedChatWork<'a>;
                type QueueFailure;
                type QueueKey;
                type QueuedClaim;
                type Submission;
            }
            constants {
                const OWNER: &'static str;
            }
            sync {
                fn normalize_context_html(value: &str) -> Option<String>;
                fn valid_source_text(value: &str) -> bool;
            }
            async {
                async fn admit_prepared_in(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    store: &crate::app::inference::store::InferenceStore,
                    target: &crate::app::messenger::native_input::Target,
                    draft: PreparedChatWork<'_>,
                    encryption: Option<&crate::core::crypto::Encryption>,
                ) -> Result<uuid::Uuid, crate::app::conversation::execution_port::work::LaunchError>;
                async fn available_slots(
                    pool: &sqlx::PgPool,
                ) -> Result<i64, crate::app::conversation::execution_port::work::LaunchError>;
                async fn claim_queued_in(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    store: &crate::app::inference::store::InferenceStore,
                    accepted: AcceptedChatWork<'_>,
                    encryption: Option<&crate::core::crypto::Encryption>,
                ) -> Result<QueuedClaim, crate::app::conversation::execution_port::work::LaunchError>;
                async fn close_queued_in(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    key: QueueKey,
                    reason: QueueFailure,
                ) -> Result<bool, crate::app::conversation::execution_port::work::LaunchError>;
                async fn queue_submission_in(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    target: &crate::app::messenger::native_input::Target,
                    draft: PreparedChatWork<'_>,
                ) -> Result<uuid::Uuid, crate::app::conversation::execution_port::work::LaunchError>;
                async fn validate_auto_models_in(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent_id: i32,
                    requester: i32,
                    encryption: Option<&crate::core::crypto::Encryption>,
                ) -> Result<(), crate::app::conversation::execution_port::work::LaunchError>;
                async fn validate_high_in(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    plan: bool,
                    agent_id: i32,
                    requester: i32,
                    reasoning: Option<&str>,
                    encryption: Option<&crate::core::crypto::Encryption>,
                ) -> Result<(), crate::app::conversation::execution_port::work::LaunchError>;
            }
        }

        pub(crate) mod replacement {
            crate::execution_ports::execution_port! {
                types {}
                constants {}
                sync {}
                async {
                    async fn confirm(
                        db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        work: uuid::Uuid,
                        old: uuid::Uuid,
                        revision: i32,
                        user: i32,
                    ) -> Result<(), crate::app::conversation::execution_port::work::LaunchError>;
                    async fn confirmed(
                        db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        work: uuid::Uuid,
                        old: uuid::Uuid,
                    ) -> Result<bool, sqlx::Error>;
                }
            }
        }
    }

    pub(crate) mod inference {
        #[cfg(test)]
        pub(crate) use crate::app::inference::work_calls::{WorkClaim, WorkDriver};
        crate::execution_ports::execution_port! {
            types {
                #[cfg(test)]
                type WorkAuthority;
                #[cfg(test)]
                type WorkStep;
            }
            constants {}
            sync {}
            async {
                #[cfg(test)]
                async fn authorize_work(
                    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    claim: &crate::app::inference::work_calls::WorkClaim,
                ) -> Result<crate::app::conversation::execution_port::work::inference::WorkAuthority, crate::app::inference::contracts::InferenceError>;
                #[cfg(test)]
                async fn authorize_work_step(
                    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    claim: &crate::app::inference::work_calls::WorkClaim,
                    step: WorkStep,
                ) -> Result<crate::app::conversation::execution_port::work::inference::WorkAuthority, crate::app::inference::contracts::InferenceError>;
                async fn valid_chat_retry_in(
                    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    work_id: uuid::Uuid,
                    attempt_id: uuid::Uuid,
                ) -> Result<bool, sqlx::Error>;
            }
        }
    }

    pub(crate) mod native_router {
        #[cfg(test)]
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn routes() -> axum::Router<crate::core::http::AppState>;
            }
            async {}
        }
    }

    pub(crate) mod native_text {
        #[cfg(test)]
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn serve(
                    pool: sqlx::PgPool,
                    encryption: Option<std::sync::Arc<crate::core::crypto::Encryption>>,
                    shutdown: tokio_util::sync::CancellationToken,
                ) -> ();
                async fn occupy_agent_slot(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                ) -> ();
            }
        }

        pub(crate) mod delegation {
            crate::execution_ports::execution_port! {
                types {}
                constants {}
                sync {}
                async {
                    async fn synthesis(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        work: uuid::Uuid,
                        attempt: uuid::Uuid,
                        chat: bool,
                    ) -> Result<bool, sqlx::Error>;
                }
            }
        }

        pub(crate) mod historical {
            #[cfg(test)]
            crate::execution_ports::execution_port! {
                types {}
                constants {}
                sync {}
                async {
                    async fn install(
                        pool: &sqlx::PgPool,
                        id: uuid::Uuid,
                        key: Option<&crate::core::crypto::Encryption>,
                    ) -> ();
                }
            }
        }
    }

    pub(crate) mod progress {
        pub(crate) mod conversation {
            crate::execution_ports::execution_port! {
                types {}
                constants {}
                sync {
                    fn observed_revision(
                        receipts: &[crate::app::conversation::mcp_port::native::ToolReceipt],
                        work: uuid::Uuid,
                    ) -> Option<i32>;
                }
                async {
                    async fn read(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        connection: i32,
                        room: uuid::Uuid,
                        list: bool,
                        arguments: &serde_json::Map<String, serde_json::Value>,
                    ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                }
            }
        }
    }

    pub(crate) mod resources {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn sanitize(row: &mut serde_json::Value);
            }
            async {}
        }
    }

    pub(crate) mod result_content {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn answer(
                    db: &mut sqlx::PgConnection,
                    work: uuid::Uuid,
                    reference: &serde_json::Value,
                ) -> Result<String, sqlx::Error>;
            }
        }
    }
}
