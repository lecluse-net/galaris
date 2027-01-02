//! MCP operations used by Calendar integration tests.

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
            async fn catalogue(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
            ) -> Result<Vec<Definition>, crate::app::inference::contracts::InferenceError>;
            async fn invoke_with_approval(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::calendar::execution_port::checkpoint::effects::EffectCall,
                encryption: &crate::core::crypto::Encryption,
            ) -> Result<Outcome, crate::app::inference::contracts::InferenceError>;
            async fn verify_receipt_with_key(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                context: &Context,
                binding: &Binding,
                call: &crate::app::calendar::execution_port::checkpoint::effects::EffectCall,
                result: &serde_json::Value,
                encryption: Option<&crate::core::crypto::Encryption>,
            ) -> Result<(), crate::app::inference::contracts::InferenceError>;
        }
    }
}
