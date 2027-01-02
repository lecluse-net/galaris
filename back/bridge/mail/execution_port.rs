//! Operations and evidence required by mail from the execution engine.

pub(crate) mod work {
    crate::execution_ports::execution_port! {
        types {
            type LaunchError;
        }
        constants {}
        sync {}
        async {
            async fn admit_mail(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                actor: &crate::core::user::Actor,
                agent: i32,
                selector: &serde_json::Value,
                paused: bool,
                key: &crate::core::crypto::Encryption,
            ) -> Result<uuid::Uuid, crate::bridge::mail::execution_port::work::LaunchError>;
        }
    }

    pub(crate) mod native_router {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn map_error(
                    error: crate::bridge::mail::execution_port::work::LaunchError,
                    headers: &axum::http::HeaderMap,
                ) -> crate::core::http::ApiError;
            }
            async {}
        }
    }
}
