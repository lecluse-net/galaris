//! Operations and evidence required by mcp from the execution engine.
crate::execution_ports::execution_port! {
    types {}
    constants {}
    sync {}
    async {
        async fn complete_work_tool(
            tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
            claim: &crate::app::inference::work_calls::WorkClaim,
            receipt: &crate::app::mcp::native::ToolReceipt,
        ) -> Result<(), crate::app::inference::contracts::InferenceError>;
        async fn execute_work_tool(
            pool: &sqlx::PgPool,
            tx: sqlx::Transaction<'static, sqlx::Postgres>,
            context: crate::app::mcp::native::Context,
            parent: &crate::app::inference::store::Claim,
            request: &crate::app::inference::contracts::InferenceRequest,
            key: &crate::core::crypto::Encryption,
            shutdown: &tokio_util::sync::CancellationToken,
            call: crate::app::mcp::execution_port::checkpoint::effects::EffectCall,
            binding: crate::app::mcp::native::Binding,
            reads: Vec<crate::app::mcp::native::ToolReceipt>,
        ) -> Result<(), crate::app::inference::contracts::InferenceError>;
    }
}

pub(crate) mod analysis_read {
    crate::execution_ports::execution_port! {
        types {
            type Permit;
        }
        constants {}
        sync {
            fn schema() -> serde_json::Value;
        }
        async {
            async fn authorize(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                agent: i32,
                task: Option<(uuid::Uuid, i32)>,
            ) -> Result<Permit, crate::app::inference::contracts::InferenceError>;
            #[cfg(test)]
            async fn drain_cancellations(pool: &sqlx::PgPool) -> Result<u64, sqlx::Error>;
            async fn offer(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                agent: i32,
                task: Option<(uuid::Uuid, i32)>,
                approval: &mut crate::app::services::native_capabilities::ConversationApproval,
            ) -> Result<Permit, crate::app::inference::contracts::InferenceError>;
        }
    }

    pub(crate) mod analyze {
        #[cfg(test)]
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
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

pub(crate) mod checkpoint {
    pub(crate) mod effects {
        crate::execution_ports::execution_port! {
            types {
                type EffectCall;
                type EffectPolicy;
            }
            constants {}
            sync {}
            async {}
        }
    }
}

pub(crate) mod execution {
    pub(crate) mod catalogue {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn service<'a>(
                    pool: &'a sqlx::PgPool,
                    context: &crate::app::mcp::native::Context,
                ) -> crate::app::tools::Tools<'a>;
            }
            async {}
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
                async fn check_in_flight_in(
                    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    inference_id: uuid::Uuid,
                    request: &crate::app::inference::contracts::InferenceRequest,
                    authority: &crate::app::inference::store::InferenceAuthority,
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                async fn verified_tools(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    claim: &crate::app::inference::work_calls::WorkClaim,
                    context: &crate::app::mcp::native::Context,
                    proof: &serde_json::Value,
                    key: &crate::core::crypto::Encryption,
                ) -> Result<Vec<crate::app::mcp::native::ToolReceipt>, crate::app::inference::contracts::InferenceError>;
                async fn waiting_tool(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    encryption: &crate::core::crypto::Encryption,
                    work_id: uuid::Uuid,
                    request_id: uuid::Uuid,
                    for_update: bool,
                ) -> Result<Option<WaitingTool>, crate::app::inference::contracts::InferenceError>;
            }
        }

        pub(crate) mod checkpoint {
            crate::execution_ports::execution_port! {
                types {}
                constants {}
                sync {}
                async {
                    async fn open_tools(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        work_id: uuid::Uuid,
                        attempt_id: uuid::Uuid,
                        run_id: uuid::Uuid,
                        proof: &serde_json::Value,
                        key: &crate::core::crypto::Encryption,
                    ) -> Result<Vec<crate::app::mcp::native::ToolReceipt>, crate::app::inference::contracts::InferenceError>;
                    async fn recovery_proof(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        claim: &crate::app::inference::work_calls::WorkClaim,
                        lease_token: uuid::Uuid,
                        predecessor: uuid::Uuid,
                        run: uuid::Uuid,
                        interrupted: bool,
                    ) -> Result<Option<serde_json::Value>, crate::app::inference::contracts::InferenceError>;
                    async fn resume_markers(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        work: uuid::Uuid,
                        attempt: uuid::Uuid,
                    ) -> Result<Option<(Option<uuid::Uuid>, Option<uuid::Uuid>)>, crate::app::inference::contracts::InferenceError>;
                    async fn save_tools(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        claim: &crate::app::inference::work_calls::WorkClaim,
                        lease: uuid::Uuid,
                        receipts: &[crate::app::mcp::native::ToolReceipt],
                        key: &crate::core::crypto::Encryption,
                        recovery: impl FnOnce(&str) -> Result<Option<String>, crate::app::inference::contracts::InferenceError>,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                    async fn save_wait(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        held: &crate::app::mcp::execution_port::work::execution::WaitingTool,
                        key: &crate::core::crypto::Encryption,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                }
            }
        }
    }

    pub(crate) mod inference {
        pub(crate) use crate::app::inference::work_calls::{WorkClaim, WorkDriver};
        crate::execution_ports::execution_port! {
            types {
                type LeafTools;
                type WorkAuthority;
            }
            constants {}
            sync {}
            async {
                async fn authorize_work(
                    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    claim: &crate::app::inference::work_calls::WorkClaim,
                ) -> Result<crate::app::mcp::execution_port::work::inference::WorkAuthority, crate::app::inference::contracts::InferenceError>;
                async fn check_lease(
                    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    lease_until: chrono::DateTime<chrono::Utc>,
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            }
        }

        pub(crate) mod process_operation {
            crate::execution_ports::execution_port! {
                types {
                    type Operation<'a>;
                }
                constants {}
                sync {
                    fn scoped(claim: &crate::app::inference::work_calls::WorkClaim) -> bool;
                }
                async {
                    async fn authorize(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        claim: &crate::app::inference::work_calls::WorkClaim,
                    ) -> Result<crate::app::mcp::execution_port::work::inference::WorkAuthority, crate::app::inference::contracts::InferenceError>;
                    async fn check_call(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        claim: &crate::app::inference::work_calls::WorkClaim,
                        call: &crate::app::mcp::execution_port::checkpoint::effects::EffectCall,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                    async fn close(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        run: uuid::Uuid,
                        id: uuid::Uuid,
                        completed: bool,
                    ) -> Result<(), sqlx::Error>;
                    async fn park(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        encryption: &crate::core::crypto::Encryption,
                        claim: &crate::app::inference::work_calls::WorkClaim,
                        token: uuid::Uuid,
                        request: uuid::Uuid,
                        binding: &crate::app::mcp::native::Binding,
                        call: &crate::app::mcp::execution_port::checkpoint::effects::EffectCall,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                }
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
                        call: &crate::app::mcp::execution_port::checkpoint::effects::EffectCall,
                        account: &impl serde::Serialize,
                        result: &serde_json::Value,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                    async fn french(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        claim: &crate::app::inference::work_calls::WorkClaim,
                    ) -> Result<bool, crate::app::inference::contracts::InferenceError>;
                    async fn lock_work_agent(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        work_id: uuid::Uuid,
                    ) -> Result<Option<i32>, crate::app::inference::contracts::InferenceError>;
                    async fn locked_tool_proof(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        claim: &crate::app::inference::work_calls::WorkClaim,
                        lease: uuid::Uuid,
                    ) -> Result<Option<serde_json::Value>, crate::app::inference::contracts::InferenceError>;
                    async fn personal_reader(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        work: uuid::Uuid,
                    ) -> Result<Option<i32>, sqlx::Error>;
                    async fn read_media(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        claim: &crate::app::inference::work_calls::WorkClaim,
                        call: &crate::app::mcp::execution_port::checkpoint::effects::EffectCall,
                        key: &crate::core::crypto::Encryption,
                    ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                    async fn record_file(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        work: uuid::Uuid,
                        operation: uuid::Uuid,
                        uri: &str,
                        title: &str,
                        name: &str,
                        revision: i32,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                    async fn requester_role(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        claim: &crate::app::inference::work_calls::WorkClaim,
                    ) -> Result<Option<i32>, crate::app::inference::contracts::InferenceError>;
                    async fn reserve(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        claim: &crate::app::inference::work_calls::WorkClaim,
                        lease: uuid::Uuid,
                        call: &crate::app::mcp::execution_port::checkpoint::effects::EffectCall,
                        account: &impl serde::Serialize,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                    async fn room_access(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        work: uuid::Uuid,
                        agent: i32,
                        user: i32,
                        connection: i32,
                        summary: bool,
                    ) -> Result<Option<uuid::Uuid>, crate::app::inference::contracts::InferenceError>;
                    async fn room_reader(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        claim: &crate::app::inference::work_calls::WorkClaim,
                        user: i32,
                        connection: i32,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                    async fn verify(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        claim: &crate::app::inference::work_calls::WorkClaim,
                        call: &crate::app::mcp::execution_port::checkpoint::effects::EffectCall,
                        account: &impl serde::Serialize,
                        result: &serde_json::Value,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                }
            }

            pub(crate) mod service_skill {
                crate::execution_ports::execution_port! {
                    types {}
                    constants {
                        const EXISTS: &'static str;
                    }
                    sync {}
                    async {
                        async fn stage(
                            tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                            agent: i32,
                            work: uuid::Uuid,
                            operation: uuid::Uuid,
                            path: &str,
                            args: &serde_json::Value,
                        ) -> Result<Option<(serde_json::Value, crate::app::skill::change::files::Pending)>, crate::app::inference::contracts::InferenceError>;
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
        pub(crate) mod delegation {
            crate::execution_ports::execution_port! {
                types {}
                constants {}
                sync {}
                async {
                    async fn account(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                    ) -> Result<(i32, i32, String), crate::app::inference::contracts::InferenceError>;
                    async fn chat_source(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        work: uuid::Uuid,
                        attempt: uuid::Uuid,
                        user: i32,
                    ) -> Result<bool, crate::app::inference::contracts::InferenceError>;
                    async fn lock_source(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        claim: &crate::app::inference::work_calls::WorkClaim,
                        lease: uuid::Uuid,
                        catalogue: bool,
                    ) -> Result<Option<Option<i32>>, crate::app::inference::contracts::InferenceError>;
                    async fn run(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        store: &crate::app::inference::store::InferenceStore,
                        key: &crate::core::crypto::Encryption,
                        agent: i32,
                        parent: (uuid::Uuid, i32),
                        args: serde_json::Value,
                        operation: Option<uuid::Uuid>,
                        internal_attempt: Option<(uuid::Uuid, bool)>,
                    ) -> Result<uuid::Uuid, crate::app::mcp::execution_port::work::LaunchError>;
                }
            }
        }
    }

    pub(crate) mod progress {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn schema() -> serde_json::Value;
            }
            async {
                async fn read(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    claim: &crate::app::inference::work_calls::WorkClaim,
                    lease: uuid::Uuid,
                    uri: &str,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn read_external(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    parent: (uuid::Uuid, i32),
                    uri: &str,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn update(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    claim: &crate::app::inference::work_calls::WorkClaim,
                    lease_token: uuid::Uuid,
                    arguments: serde_json::Map<String, serde_json::Value>,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn verify_read(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    claim: &crate::app::inference::work_calls::WorkClaim,
                    lease: uuid::Uuid,
                    uri: &str,
                    result: &serde_json::Value,
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            }
        }

        pub(crate) mod amendment {
            crate::execution_ports::execution_port! {
                types {
                    type Actor;
                }
                constants {}
                sync {
                    fn requested(
                        call: &crate::app::mcp::execution_port::checkpoint::effects::EffectCall,
                    ) -> bool;
                }
                async {}
            }
        }

        pub(crate) mod control {
            crate::execution_ports::execution_port! {
                types {
                    type ConversationControl;
                }
                constants {}
                sync {}
                async {
                    async fn actor(
                        db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        claim: &crate::app::inference::work_calls::WorkClaim,
                        lease: uuid::Uuid,
                    ) -> Result<i32, crate::app::inference::contracts::InferenceError>;
                    async fn apply(
                        db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        claim: &crate::app::inference::work_calls::WorkClaim,
                        lease: uuid::Uuid,
                        op: crate::app::services::native_capabilities::WorkControl,
                        args: serde_json::Value,
                    ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                    async fn locked_actor(
                        db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        auth: &crate::app::mcp::execution_port::work::inference::WorkAuthority,
                        lease: uuid::Uuid,
                    ) -> Result<i32, crate::app::inference::contracts::InferenceError>;
                }
            }
        }

        pub(crate) mod conversation {
            crate::execution_ports::execution_port! {
                types {}
                constants {}
                sync {
                    fn observed_revision(
                        receipts: &[crate::app::mcp::native::ToolReceipt],
                        work: uuid::Uuid,
                    ) -> Option<i32>;
                    fn schema(list: bool) -> serde_json::Value;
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
                    async fn scope(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        connection: i32,
                    ) -> Result<String, crate::app::inference::contracts::InferenceError>;
                    async fn verify(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        connection: i32,
                        room: uuid::Uuid,
                        list: bool,
                        arguments: &serde_json::Map<String, serde_json::Value>,
                        result: &serde_json::Value,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                }
            }
        }

        pub(crate) mod external {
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
                        work: (uuid::Uuid, i32),
                        control: Option<crate::app::services::native_capabilities::WorkControl>,
                    ) -> Result<Permit, crate::app::inference::contracts::InferenceError>;
                }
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
