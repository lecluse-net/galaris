//! Last read-only installation check before the host removes obsolete .env
//! entries. This command never creates a key or repairs a missing preference.
use std::env;

use crate::core::{crypto::Encryption, dbadmin::DbAdminError, params};
use sqlx::{PgPool, Postgres, Transaction};

const PREFERENCES: &[&str] = &[
    "LOGFIRE_TOKEN",
    "BROWSER_SESSION_TTL_SECONDS",
    "BROWSER_MAX_SESSIONS",
    "MESSENGER_MAX_INLINE_MB",
    "PYDANTIC_AI_BINARY_INPUT_MAX_BYTES",
];

// A redirected host, empty database or lost key must never be treated as a
// new installation. A retry may already have renamed tasks to work.
pub(crate) async fn verify_identity(mut db: sqlx::PgConnection) -> Result<(), String> {
    let stored = sqlx::query_scalar::<_, String>(
        "SELECT value FROM public.params WHERE name='AUTH_SECRET_KEY'
         AND to_regclass('public.users') IS NOT NULL AND to_regclass('public.documents') IS NOT NULL
         AND COALESCE(to_regclass('public.tasks'),to_regclass('public.work')) IS NOT NULL",
    )
    .fetch_one(&mut db)
    .await
    .map_err(|_| "Cannot verify the existing Galaris database and signing identity")?;
    let key = env::var("ENCRYPTION_MASTER_KEY").map_err(|_| "Missing encryption master key")?;
    let encryption =
        Encryption::from_master_key(Some(&key), env::var("APP_ENV").as_deref() == Ok("dev"))?;
    params::reveal_auth_key(Some(&stored), &encryption)
        .map_err(|_| "Cannot authenticate the installed Galaris signing identity")?;
    Ok(())
}

pub(crate) async fn verify(
    pool: &PgPool,
    master_key: Option<&str>,
    development: bool,
) -> Result<(), DbAdminError> {
    let encryption = Encryption::from_master_key(master_key, development)
        .map_err(DbAdminError::Message)?;
    let token = tokio::fs::read_to_string("/run/galaris-browser/token")
        .await
        .map_err(|error| {
            DbAdminError::Plan(format!("Cannot read shared browser credential ({:?})", error.kind()))
        })?;
    check_browser_token(&token)?;
    let mut tx = pool.begin().await?;
    verify_persisted(&mut tx, &encryption, development).await?;
    tx.commit().await?;
    Ok(())
}

fn check_browser_token(token: &str) -> Result<(), DbAdminError> {
    if token.trim().chars().count() < 32 {
        return Err(DbAdminError::Message("The shared browser credential is invalid"));
    }
    Ok(())
}

async fn verify_persisted(
    tx: &mut Transaction<'_, Postgres>,
    encryption: &Encryption,
    development: bool,
) -> Result<(), DbAdminError> {
    let mut names = PREFERENCES.to_vec();
    names.push(params::AUTH_SECRET_KEY);
    let values = params::lock_stored_values(tx, &names).await?;
    params::reveal_auth_key(
        values.get(params::AUTH_SECRET_KEY).and_then(Option::as_deref),
        encryption,
    )?;
    params::web_push::read_locked(tx, encryption)
        .await
        .map_err(|error| match error {
            params::web_push::Error::Database(cause) => DbAdminError::Database(cause),
            other => DbAdminError::Plan(other.to_string()),
        })?
        .ok_or(DbAdminError::Message("The persistent Web Push identity is missing"))?;
    for &name in PREFERENCES {
        let value = values.get(name).ok_or_else(|| {
            DbAdminError::Plan(format!("The {name} preference has not been initialized"))
        })?;
        params::validate_stored_preference(name, value.as_deref(), encryption, development)
            .map_err(|problem| DbAdminError::Plan(format!("Invalid {name} preference ({problem})")))?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/internal_secrets/mod.rs"]
mod tests;
