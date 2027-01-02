//! Operations and evidence required by process from the execution engine.

pub(crate) mod work {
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
            }
        }

        pub(crate) mod input {
            #[cfg(test)]
            crate::execution_ports::execution_port! {
                types {}
                constants {}
                sync {}
                async {
                    async fn assert_answered_run(
                        pool: &sqlx::PgPool,
                        work: uuid::Uuid,
                        execution_calls: i64,
                        answered_attempts: i64,
                    ) -> Result<(), sqlx::Error>;
                }
            }
        }
    }
}
