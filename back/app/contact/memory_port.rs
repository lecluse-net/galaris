//! Contact retains ownership of reference changes in Memory's forgetting transaction.
crate::execution_ports::execution_port! {
    types {
        type ContactForgetError;
        #[cfg(target_os = "linux")]
        type CleanupRoots;
        #[cfg(all(test, target_os = "linux"))]
        type LegacyCleanup;
    }
    constants {}
    sync {
        #[cfg(test)]
        fn routes() -> axum::Router<crate::core::http::AppState>;
    }
    async {
        async fn merge_contact_links(
            db: &mut sqlx::PgConnection, from: uuid::Uuid, to: uuid::Uuid,
        ) -> Result<u64, sqlx::Error>;
        #[cfg(all(test, target_os = "linux"))]
        async fn process_legacy_cleanup(
            pool: &sqlx::PgPool, root: &std::path::Path, job: Option<uuid::Uuid>,
        ) -> Result<LegacyCleanup, sqlx::Error>;
    }
}

pub(crate) mod projection {
    crate::execution_ports::execution_port! {
        types {
            type ContactProjection<'a>;
        }
        constants {}
        sync {}
        async {
            async fn sync_contact_projection(
                db: &mut sqlx::PgConnection, projection: ContactProjection<'_>, create: bool,
            ) -> Result<(), sqlx::Error>;
            async fn stage_merged_metadata(
                db: &mut sqlx::PgConnection, agent: i32, id: uuid::Uuid,
                user: Option<i32>, metadata: &serde_json::Value,
            ) -> Result<(), sqlx::Error>;
            async fn retire_merged_contact(
                db: &mut sqlx::PgConnection, agent: i32, id: uuid::Uuid,
                survivor: uuid::Uuid, user: Option<i32>,
            ) -> Result<bool, sqlx::Error>;
        }
    }
}

pub(crate) trait Forget {
    type Outcome<T>;
    async fn forget<T>(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        actor: &crate::core::user::Actor,
        contact: uuid::Uuid,
        clear: impl AsyncFnOnce(&mut sqlx::PgConnection, i32, uuid::Uuid) -> Result<T, sqlx::Error>,
    ) -> Result<Self::Outcome<T>, ContactForgetError>;
}
