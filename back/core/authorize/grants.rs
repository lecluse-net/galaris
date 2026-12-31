use axum::http::{HeaderMap, StatusCode};
use crate::core::{http::ApiError, user::Actor};

pub trait ActorGrants {
    fn lock_grant(
        &self,
        db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        headers: &HeaderMap,
        privileges: &[&str],
    ) -> impl Future<Output = Result<(), ApiError>> + Send;
    fn lock_grants(
        &self,
        db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        headers: &HeaderMap,
        required_any: &[&str],
        optional: &[&str],
    ) -> impl Future<Output = Result<std::collections::BTreeSet<String>, ApiError>> + Send;
}

fn grant_unavailable() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "The required privilege is no longer available")
}

impl ActorGrants for Actor {
    /// Pin the current web session or API token and role for a privileged write.
    async fn lock_grant(
        &self,
        db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        headers: &HeaderMap,
        privileges: &[&str],
    ) -> Result<(), ApiError> {
        self.lock_identity(db, headers).await?;
        if !super::lock_any(db, self.user.id, self.role_id, privileges).await? {
            return Err(grant_unavailable());
        }
        Ok(())
    }

    /// Resolve scope extensions together with the primary authorization.
    /// Optional codes can widen scope only after a required code matched.
    async fn lock_grants(
        &self,
        db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        headers: &HeaderMap,
        required_any: &[&str],
        optional: &[&str],
    ) -> Result<std::collections::BTreeSet<String>, ApiError> {
        self.lock_identity(db, headers).await?;
        let codes = [required_any, optional].concat();
        let grants = super::lock_granted_codes_in(db, self.user.id, self.role_id, &codes).await?;
        if !required_any.iter().any(|code| grants.contains(*code)) {
            return Err(grant_unavailable());
        }
        Ok(grants)
    }
}
