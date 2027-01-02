//! MCP operations used by Skill integration tests.

pub(crate) mod native {
    crate::execution_ports::execution_port! {
        types {
            type Context;
            type Definition;
            type Binding;
            type Outcome;
        }
        constants {}
        sync {}
        async {
            async fn catalogue_with_key(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                key: Option<&crate::core::crypto::Encryption>,
            ) -> Result<Vec<Definition>, crate::app::inference::contracts::InferenceError>;
            async fn invoke_with_approval(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::skill::execution_port::checkpoint::effects::EffectCall,
                encryption: &crate::core::crypto::Encryption,
            ) -> Result<Outcome, crate::app::inference::contracts::InferenceError>;
            async fn verify_receipt(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::skill::execution_port::checkpoint::effects::EffectCall,
                result: &serde_json::Value,
            ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            async fn resume(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::skill::execution_port::checkpoint::effects::EffectCall,
                request_id: uuid::Uuid,
                encryption: &crate::core::crypto::Encryption,
            ) -> Result<Outcome, crate::app::inference::contracts::InferenceError>;
            async fn verify_approved_receipt(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::skill::execution_port::checkpoint::effects::EffectCall,
                request_id: uuid::Uuid,
                encryption: &crate::core::crypto::Encryption,
                result: &serde_json::Value,
            ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            async fn prepare_dispatch(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::skill::execution_port::checkpoint::effects::EffectCall,
                id: uuid::Uuid,
                key: &crate::core::crypto::Encryption,
            ) -> Result<Option<crate::app::services::team_directory::approval::dispatch::Job>, crate::app::inference::contracts::InferenceError>;
        }
    }

    pub(crate) mod service_skill {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn prepare(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    context: &crate::app::skill::mcp_port::native::Context,
                    binding: &crate::app::skill::mcp_port::native::Binding,
                    call: &crate::app::skill::execution_port::checkpoint::effects::EffectCall,
                ) -> Result<(crate::app::skill::mcp_port::native::Outcome, Option<crate::app::skill::change::files::Pending>), crate::app::inference::contracts::InferenceError>;
            }
        }
    }
}
