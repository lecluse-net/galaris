//! Galaris migration contribution. A Python upgrade must authenticate the
//! original signing identity before any changes, including on retries.
use std::env;

use crate::core::{
    crypto::Encryption,
    dbadmin::DbAdminError,
    params::{self, AUTH_SECRET_KEY, reveal_auth_key},
};
use sqlx::PgConnection;

pub(crate) async fn verify_identity(mut db: PgConnection) -> Result<(), String> {
    let master = env::var("ENCRYPTION_MASTER_KEY").map_err(|_| "Missing encryption master key")?;
    let encryption =
        Encryption::from_master_key(Some(&master), env::var("APP_ENV").as_deref() == Ok("dev"))?;
    verify_signing_key(&mut db, &encryption).await.map_err(|error| error.to_string())
}

/// Also registered at the end of full convergence, before commit.
pub(crate) async fn verify_signing_key(db: &mut PgConnection, encryption: &Encryption) -> Result<(), DbAdminError> {
    let value = params::stored_value_in(db, AUTH_SECRET_KEY).await?;
    reveal_auth_key(value.as_deref(), encryption)?;
    Ok(())
}

/// Run after schema expansion. Never replace a present but unreadable key.
/// This required dataset rolls back with the rest of the migration on error.
pub(crate) async fn seed_defaults(
    connection: &mut PgConnection,
    encryption: &Encryption,
) -> Result<(), DbAdminError> {
    let stored = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name = $1 FOR UPDATE",
    )
    .bind(AUTH_SECRET_KEY)
    .fetch_optional(&mut *connection)
    .await?;
    match stored {
        Some(value) => {
            reveal_auth_key(value.as_deref(), encryption)?;
        }
        None => {
            let mut secret = [0; 32];
            getrandom::fill(&mut secret).map_err(|_| {
                DbAdminError::Message("Could not generate the persistent signing key")
            })?;
            sqlx::query(
                "INSERT INTO public.params(name, value) VALUES ($1, $2) ON CONFLICT (name) DO NOTHING",
            )
            .bind(AUTH_SECRET_KEY)
            .bind(encryption.encrypt(&hex::encode(secret)))
            .execute(&mut *connection)
            .await?;
            verify_signing_key(connection, encryption).await?;
        }
    }
    params::seed_catalogue(connection, encryption).await
}

#[cfg(test)]
#[path = "../tests/backend/signing_key.rs"]
mod tests;
