//! Operations and evidence required by services from the execution engine.

pub(crate) mod analysis_read {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {
            fn schema() -> serde_json::Value;
        }
        async {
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
        }
    }

    pub(crate) mod analyze {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn schema() -> serde_json::Value;
            }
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
            }
        }
    }
}

pub(crate) mod checkpoint {
    pub(crate) mod effects {
        crate::execution_ports::execution_port! {
            types {
                type EffectCall;
            }
            constants {}
            sync {}
            async {}
        }
    }
}

pub(crate) mod claude {
    #[cfg(test)]
    crate::execution_ports::execution_port! {
        types {
            type PendingToolSession;
        }
        constants {}
        sync {}
        async {}
    }
}

pub(crate) mod work {
    crate::execution_ports::execution_port! {
        types {
            type ProcessResult;
        }
        constants {}
        sync {}
        async {}
    }

    pub(crate) mod execution {
        crate::execution_ports::execution_port! {
            types {
                type WaitingTool;
            }
            constants {}
            sync {}
            async {
                async fn parked_tool(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    encryption: &crate::core::crypto::Encryption,
                    work_id: uuid::Uuid,
                    request_id: uuid::Uuid,
                    for_update: bool,
                ) -> Result<Option<(crate::app::inference::work_calls::WorkClaim, i32, crate::app::services::providers::mcp::native::Binding, crate::app::services::execution_port::checkpoint::effects::EffectCall)>, crate::app::inference::contracts::InferenceError>;
                async fn waiting_tool(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    encryption: &crate::core::crypto::Encryption,
                    work_id: uuid::Uuid,
                    request_id: uuid::Uuid,
                    for_update: bool,
                ) -> Result<Option<WaitingTool>, crate::app::inference::contracts::InferenceError>;
            }
        }
    }

    pub(crate) mod inference {
        crate::execution_ports::execution_port! {
            types {
                type WorkAuthority;
            }
            constants {}
            sync {}
            async {
                async fn authorize_work(
                    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    claim: &crate::app::inference::work_calls::WorkClaim,
                ) -> Result<crate::app::services::execution_port::work::inference::WorkAuthority, crate::app::inference::contracts::InferenceError>;
            }
        }

        pub(crate) mod tool_effects {
            crate::execution_ports::execution_port! {
                types {}
                constants {}
                sync {}
                async {
                    async fn finish(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        claim: &crate::app::inference::work_calls::WorkClaim,
                        call: &crate::app::services::execution_port::checkpoint::effects::EffectCall,
                        account: &impl serde::Serialize,
                        result: &serde_json::Value,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                    async fn personal_reader(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        work: uuid::Uuid,
                    ) -> Result<Option<i32>, sqlx::Error>;
                    async fn record_file(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        work: uuid::Uuid,
                        operation: uuid::Uuid,
                        uri: &str,
                        title: &str,
                        name: &str,
                        revision: i32,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                    async fn runtime_snapshot(
                        db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        work: uuid::Uuid,
                        attempt: uuid::Uuid,
                    ) -> Result<Option<serde_json::Value>, sqlx::Error>;
                }
            }

            pub(crate) mod service_skill {
                crate::execution_ports::execution_port! {
                    types {}
                    constants {}
                    sync {}
                    async {
                        async fn stage(
                            tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                            agent: i32,
                            work: uuid::Uuid,
                            operation: uuid::Uuid,
                            path: &str,
                            args: &serde_json::Value,
                        ) -> Result<Option<(serde_json::Value, crate::app::services::providers::skill::change::files::Pending)>, crate::app::inference::contracts::InferenceError>;
                        async fn validate(
                            tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                            agent: i32,
                            work: uuid::Uuid,
                            args: &serde_json::Value,
                        ) -> Result<i32, crate::app::inference::contracts::InferenceError>;
                        async fn verify(
                            tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                            agent: i32,
                            args: &serde_json::Value,
                            path: &str,
                            result: &serde_json::Value,
                        ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                    }
                }
            }
        }
    }

    pub(crate) mod native_text {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn managed_snapshot(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    key: &crate::core::crypto::Encryption,
                    agent: i32,
                    work: uuid::Uuid,
                    attempt: uuid::Uuid,
                    run: uuid::Uuid,
                    grant: uuid::Uuid,
                    token: i32,
                    control: bool,
                ) -> Result<Option<serde_json::Value>, sqlx::Error>;
            }
        }
    }

    pub(crate) mod service_deleted {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn release_approval(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    id: uuid::Uuid,
                ) -> Result<bool, sqlx::Error>;
                async fn settle_process(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    result: crate::app::services::execution_port::work::ProcessResult,
                ) -> Result<(), sqlx::Error>;
            }
        }
    }

    pub(crate) mod skill_admission {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn authorized(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    work: uuid::Uuid,
                ) -> Result<Option<String>, crate::app::inference::contracts::InferenceError>;
            }
        }
    }
}
