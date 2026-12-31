//! Last read-only installation check before the host removes obsolete .env
//! entries. This command never creates a key or repairs a missing preference.

use crate::core::{crypto::Encryption, dbadmin::DbAdminError, params};
use sqlx::{PgPool, Postgres, Transaction};

const PREFERENCES: &[&str] = &[
    "LOGFIRE_TOKEN",
    "BROWSER_SESSION_TTL_SECONDS",
    "BROWSER_MAX_SESSIONS",
    "MESSENGER_MAX_INLINE_MB",
    "PYDANTIC_AI_BINARY_INPUT_MAX_BYTES",
];

pub async fn verify(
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
        validate_stored_preference(name, value.as_deref(), encryption, development)
            .map_err(|problem| DbAdminError::Plan(format!("Invalid {name} preference ({problem})")))?;
    }
    Ok(())
}

/// Installation must reject invalid persisted values before cleaning the
/// environment. Runtime reads can instead fall back to catalogue defaults.
fn validate_stored_preference(
    name: &str,
    value: Option<&str>,
    encryption: &Encryption,
    development: bool,
) -> Result<(), &'static str> {
    let parameter = params::definitions::find_parameter(name).ok_or("Unknown preference")?;
    let value = match value {
        Some(stored) if parameter.secret => Some(params::reveal_managed_secret(encryption, stored)?.into_owned()),
        other => other.map(str::to_owned),
    };
    parameter.normalize(value, development).map(|_| ())
}

#[cfg(test)]
#[path = "../tests/backend/internal_secrets.rs"]
mod tests;
