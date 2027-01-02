//! Operations and evidence required by messenger from the execution engine.

pub(crate) mod work {
    pub(crate) mod execution {
        #[cfg(test)]
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn exercise_attachment(
                    pool: &sqlx::PgPool,
                    key: &crate::core::crypto::Encryption,
                    agent: i32,
                    requester: i32,
                    uri: &str,
                ) -> Result<(), Box<dyn std::error::Error>>;
            }
        }
    }
}
