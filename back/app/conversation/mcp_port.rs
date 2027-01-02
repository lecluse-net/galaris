//! MCP operations used by Conversation.

pub(crate) mod arguments {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {
            fn normalize(
                schema: &serde_json::Value,
                arguments: &mut serde_json::Map<String, serde_json::Value>,
            );
        }
        async {}
    }
}

#[cfg(test)]
pub(crate) mod system {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {}
        async {
            async fn ensure_system_token(
                pool: &sqlx::PgPool,
                agent: i32,
                key: &crate::core::crypto::Encryption,
            ) -> Result<String, crate::core::http::ApiError>;
        }
    }
}

pub(crate) mod native {
    crate::execution_ports::execution_port! {
        types {
            type Context;
            type Definition;
            type Binding;
            type Outcome;
            type ToolReceipt;
            #[cfg(test)]
            type Registry;
        }
        constants {
            const READ_UNAVAILABLE: &'static str;
            const REQUIRES_PROCESSING: &'static str;
        }
        sync {
            fn deep_service_proposal(
                claim: &crate::app::inference::round_requests::DeepClaim,
                requester: i32,
                room: uuid::Uuid,
                binding: &Binding,
                call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
            ) -> Result<crate::app::services::team_directory::approval::DirectoryApprovalProposal, crate::app::inference::contracts::InferenceError>;
            fn is_service_change(name: &str) -> bool;
            fn is_mail_read(name: &str) -> bool;
            #[cfg(test)]
            fn install_test_documentation(
                agent: i32,
                snapshot: crate::app::documentation::Snapshots,
            ) -> Registry;
            #[cfg(test)]
            fn sensitive_context(definitions: &[Definition]) -> Vec<Binding>;
        }
        async {
            async fn verify(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
            ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            async fn verify_sensitive_context(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                bindings: &[Binding],
            ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            async fn invoke_with_approval(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                encryption: &crate::core::crypto::Encryption,
            ) -> Result<Outcome, crate::app::inference::contracts::InferenceError>;
            async fn reject_preparation(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                error: crate::app::inference::contracts::InferenceError,
            ) -> Result<Outcome, crate::app::inference::contracts::InferenceError>;
            async fn file_read_plan(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                key: &crate::core::crypto::Encryption,
            ) -> Result<Option<crate::app::file_share::tools::Plan>, crate::app::inference::contracts::InferenceError>;
            async fn console_probe(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                key: &crate::core::crypto::Encryption,
            ) -> Result<crate::app::console::Probe, crate::app::inference::contracts::InferenceError>;
            async fn mail_plan(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                key: &crate::core::crypto::Encryption,
            ) -> Result<crate::bridge::mail::agent::Plan, crate::app::inference::contracts::InferenceError>;
            #[cfg(test)]
            async fn invoke(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
            ) -> Result<Outcome, crate::app::inference::contracts::InferenceError>;
            #[cfg(test)]
            async fn verify_receipt(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                result: &serde_json::Value,
            ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            #[cfg(test)]
            async fn catalogue(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
            ) -> Result<Vec<Definition>, crate::app::inference::contracts::InferenceError>;
            #[cfg(test)]
            async fn catalogue_with_approval(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
            ) -> Result<Vec<Definition>, crate::app::inference::contracts::InferenceError>;
            #[cfg(test)]
            async fn respond_to_process(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                ctx: &Context,
                binding: &Binding,
                call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
            ) -> Result<Outcome, crate::app::inference::contracts::InferenceError>;
            #[cfg(test)]
            async fn verify_receipt_with_key(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                result: &serde_json::Value,
                encryption: Option<&crate::core::crypto::Encryption>,
            ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            #[cfg(test)]
            async fn invoke_conversation_control(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                receipts: &[ToolReceipt],
            ) -> Result<Outcome, crate::app::inference::contracts::InferenceError>;
            #[cfg(test)]
            async fn verify_conversation_control(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                result: &serde_json::Value,
            ) -> Result<(), crate::app::inference::contracts::InferenceError>;
        }
    }

    pub(crate) mod trace {
        crate::execution_ports::execution_port! {
            types {}
            constants {
                const INLINE_SECRET: &'static str;
            }
            sync {
                fn text(value: &str) -> String;
                fn projected(value: &serde_json::Value) -> serde_json::Value;
            }
            async {}
        }
    }

    pub(crate) mod console {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn command(name: &str) -> bool;
                fn validate(
                    binding: &crate::app::conversation::mcp_port::native::Binding,
                    call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                    receipts: &[crate::app::conversation::mcp_port::native::ToolReceipt],
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                fn direct(binding: &crate::app::conversation::mcp_port::native::Binding) -> bool;
            }
            async {
                async fn prepare(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    context: &crate::app::conversation::mcp_port::native::Context,
                    binding: &crate::app::conversation::mcp_port::native::Binding,
                    call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                    key: &crate::core::crypto::Encryption,
                ) -> Result<crate::app::console::CommandPlan, crate::app::inference::contracts::InferenceError>;
                async fn check(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    context: &crate::app::conversation::mcp_port::native::Context,
                    binding: &crate::app::conversation::mcp_port::native::Binding,
                    call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                ) -> Result<crate::app::console::CommandRequest, crate::app::inference::contracts::InferenceError>;
            }
        }

        pub(crate) mod work {
            crate::execution_ports::execution_port! {
                types {
                    type Grant;
                    type WorkTool;
                }
                constants {}
                sync {
                    fn text(
                        receipt: &crate::app::conversation::mcp_port::native::ToolReceipt,
                        entries: &[crate::app::conversation::mcp_port::native::Definition],
                    ) -> String;
                    fn proposal_arguments(
                        message: &crate::app::inference::contracts::AIMessage,
                        tools: &[serde_json::Value],
                    ) -> Result<serde_json::Map<String, serde_json::Value>, crate::app::inference::contracts::InferenceError>;
                }
                async {}
            }
        }
    }

    pub(crate) mod probe {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn overwrite(
                    call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                    binding: &crate::app::conversation::mcp_port::native::Binding,
                ) -> bool;
            }
            async {}
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) mod media {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn prepare(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    context: &crate::app::conversation::mcp_port::native::Context,
                    binding: &crate::app::conversation::mcp_port::native::Binding,
                    call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                    key: &crate::core::crypto::Encryption,
                ) -> Result<crate::app::multimedia::analysis::Plan, crate::app::inference::contracts::InferenceError>;
            }
        }
    }

    pub(crate) mod search {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn direct(binding: &crate::app::conversation::mcp_port::native::Binding) -> bool;
            }
            async {
                async fn prepare(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    context: &crate::app::conversation::mcp_port::native::Context,
                    binding: &crate::app::conversation::mcp_port::native::Binding,
                    call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                ) -> Result<crate::app::services::native_capabilities::search::Plan, crate::app::inference::contracts::InferenceError>;
            }
        }
    }

    #[cfg(test)]
    pub(crate) mod conversation_approval {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn required(
                    context: &crate::app::conversation::mcp_port::native::Context,
                    binding: &crate::app::conversation::mcp_port::native::Binding,
                ) -> bool;
            }
            async {
                async fn request(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    context: &crate::app::conversation::mcp_port::native::Context,
                    key: &crate::core::crypto::Encryption,
                    binding: &crate::app::conversation::mcp_port::native::Binding,
                    call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                async fn execute(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    context: &crate::app::conversation::mcp_port::native::Context,
                    key: &crate::core::crypto::Encryption,
                    binding: &crate::app::conversation::mcp_port::native::Binding,
                    call: &crate::app::conversation::execution_port::checkpoint::effects::EffectCall,
                ) -> Result<crate::app::conversation::mcp_port::native::Outcome, crate::app::inference::contracts::InferenceError>;
            }
        }
    }
}

#[cfg(test)]
pub(crate) trait DocumentationScope {
    async fn with_documentation<F: Future>(
        snapshot: crate::app::documentation::Snapshots,
        future: F,
    ) -> F::Output;
}
