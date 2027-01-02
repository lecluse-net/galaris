//! Operations and evidence required by skill from the execution engine.

pub(crate) mod checkpoint {
    pub(crate) mod effects {
        #[cfg(test)]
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

pub(crate) mod work {
    pub(crate) mod execution {
        #[cfg(test)]
        crate::execution_ports::execution_port! {
            types {
                type WaitingTool;
            }
            constants {}
            sync {}
            async {}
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

    pub(crate) mod skill_admission {
        #[cfg(test)]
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
