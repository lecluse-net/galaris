//! Operations and evidence required by goal from the execution engine.

pub(crate) mod work {
    crate::execution_ports::execution_port! {
        types {
            type LaunchError;
        }
        constants {}
        sync {}
        async {
            async fn lock_idle_agent(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                agent: i32,
            ) -> Result<bool, sqlx::Error>;
            async fn release_goal_judgement_for_terminal_work(
                db: &mut sqlx::PgConnection,
                work_id: uuid::Uuid,
                expected_revision: Option<i32>,
            ) -> Result<Option<f64>, sqlx::Error>;
        }
    }

    pub(crate) mod goal_outcome {
        crate::execution_ports::execution_port! {
            types {
                type TerminalOutcome;
            }
            constants {}
            sync {}
            async {
                async fn load_terminal(
                    db: &mut sqlx::PgConnection,
                    goal_id: uuid::Uuid,
                    cycle_id: uuid::Uuid,
                    work_id: uuid::Uuid,
                ) -> Result<Option<TerminalOutcome>, sqlx::Error>;
            }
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
            }
        }

        pub(crate) mod input {
            crate::execution_ports::execution_port! {
                types {}
                constants {}
                sync {}
                async {
                    #[cfg(test)]
                    async fn assert_answered_run(
                        pool: &sqlx::PgPool,
                        work: uuid::Uuid,
                        execution_calls: i64,
                        answered_attempts: i64,
                    ) -> Result<(), sqlx::Error>;
                    async fn resume(
                        pool: &sqlx::PgPool,
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        key: &crate::core::crypto::Encryption,
                        work: uuid::Uuid,
                        agent: i32,
                        user: i32,
                        question: &serde_json::Value,
                    ) -> Result<(), crate::app::goal::execution_port::work::LaunchError>;
                }
            }
        }
    }

    pub(crate) mod scheduled_admission {
        pub(crate) mod referrer {
            crate::execution_ports::execution_port! {
                types {
                    type Reminder;
                }
                constants {
                    const OWNER: &'static str;
                }
                sync {}
                async {
                    async fn stage(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        work: uuid::Uuid,
                        id: uuid::Uuid,
                        child: uuid::Uuid,
                        room: uuid::Uuid,
                        account: i32,
                        peer: &str,
                        platform: &str,
                        body: &str,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                    async fn deliver(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        work: uuid::Uuid,
                        id: uuid::Uuid,
                        child: uuid::Uuid,
                        body: &str,
                        text: &str,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                    async fn advance_reminder(
                        db: &mut sqlx::PgConnection,
                        child: uuid::Uuid,
                        limit: i32,
                    ) -> Result<Option<Reminder>, sqlx::Error>;
                }
            }
        }
    }
}
