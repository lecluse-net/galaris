mod administration;
mod definitions;
pub(crate) mod internal_secrets;
pub mod models;
pub mod privileges;
pub(crate) mod prompt;
mod routes;
mod store;
pub(crate) use administration::{lock as lock_for_update, save as save_locked};
pub(crate) use store::{invalidate, stored_values};
// The Chat Web Push transport does not yet invoke the identity port.
#[allow(dead_code)]
pub(crate) mod web_push;

use std::{borrow::Cow, collections::BTreeMap};

use sqlx::{PgConnection, PgExecutor, PgPool};

use crate::core::dbadmin::DbAdminError;
use crate::core::crypto::{self, Encryption};
pub(crate) use definitions::{
    WORK_BUDGET_NAMES, WORK_BUDGET_SHARE_GOAL, WORK_ROOT_MAX_COST, WORK_ROOT_MAX_SECONDS,
    WORK_ROOT_MAX_TOKENS, WORK_ROOT_RESERVE_COST, WORK_ROOT_RESERVE_TOKENS,
};
pub use routes::routes;

pub(crate) const RESOURCE_LIMIT_SQL: &str =
    "SELECT value FROM public.params WHERE name='MEMORY_RESOURCE_MAX_BYTES'";

pub const AUTH_SECRET_KEY: &str = "AUTH_SECRET_KEY";
pub const ALLOW_USER_REGISTRATION: &str = "ALLOW_USER_REGISTRATION";

/// Expose only the public policy pairs used by the settings UI.
pub(crate) fn access_policies() -> impl Iterator<Item = (&'static str, [&'static str; 2])> {
    definitions::catalogue()
        .iter()
        .filter_map(|parameter| Some((parameter.name.as_str(), parameter.privileges()?)))
}

/// Resolve editable instructions in one transaction snapshot, in composition order.
pub(crate) async fn prompts_in(db: &mut PgConnection, names: &[&str]) -> Result<String, sqlx::Error> {
    let mut stored = lock_stored_values(db, names).await?;
    let mut parts = Vec::new();
    for &name in names {
        let parameter = definitions::find_parameter(name)
            .filter(|p| !p.secret && p.prompt_default().is_some())
            .ok_or_else(|| sqlx::Error::Protocol(format!("Unknown prompt parameter {name}")))?;
        let value = parameter.normalize(stored.remove(name).flatten(), is_dev())
            .map_err(|error| sqlx::Error::Protocol(error.to_owned()))?;
        if let Some(text) = parameter.display_value(value).filter(|text| !text.trim().is_empty()) {
            parts.push(text);
        }
    }
    Ok(parts.join("\n\n"))
}

fn is_dev() -> bool {
    std::env::var("APP_ENV").as_deref() == Ok("dev")
}

pub use store::stored_value;

/// Applies only to remote cleanup and result delivery. Zero disables the deadline.
pub(crate) async fn remote_finalization_timeout(pool: &PgPool) -> std::time::Duration {
    const KEY: &str = "REMOTE_FINALIZATION_TIMEOUT_SECONDS";
    let stored = stored_value(pool, KEY).await.unwrap_or_else(|error| {
        tracing::warn!(%error, "Using default remote finalization timeout");
        None
    });
    let seconds = normalized_runtime_value(KEY, stored.as_deref())
        .and_then(|value| value.parse().ok())
        .expect("integer remote finalization timeout in parameter catalogue");
    std::time::Duration::from_secs(seconds)
}

/// Bypass the runtime store for transaction-local or authoritative reads.
pub(crate) async fn stored_value_in<'e>(
    database: impl PgExecutor<'e>,
    name: &str,
) -> Result<Option<String>, sqlx::Error> {
    Ok(
        sqlx::query_scalar::<_, Option<String>>("SELECT value FROM public.params WHERE name = $1")
            .bind(name)
            .fetch_optional(database)
            .await?
            .flatten(),
    )
}

pub(crate) async fn stored_values_in<'e>(
    database: impl PgExecutor<'e>,
    names: &[&str],
) -> Result<BTreeMap<String, Option<String>>, sqlx::Error> {
    Ok(sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT name, value FROM public.params WHERE name = ANY($1)",
    )
    .bind(names)
    .fetch_all(database)
    .await?
    .into_iter()
    .collect())
}

/// Read and protect a single setting through the caller's commit.
pub(crate) async fn lock_stored_value(
    db: &mut PgConnection,
    name: &str,
) -> Result<Option<String>, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name=$1 FOR SHARE",
    )
    .bind(name)
    .fetch_optional(db)
    .await?
    .flatten())
}

/// Hold shared locks when a business mutation is derived from these settings.
pub(crate) async fn lock_stored_values(
    transaction: &mut PgConnection,
    names: &[&str],
) -> Result<BTreeMap<String, Option<String>>, sqlx::Error> {
    Ok(sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT name, value FROM public.params WHERE name = ANY($1) ORDER BY name FOR SHARE",
    )
    .bind(names)
    .fetch_all(transaction)
    .await?
    .into_iter()
    .collect())
}

/// Write an internal scalar that has no prompt digest. Public settings use
/// the administration path and its transactional notification.
pub(crate) async fn set_value_if_changed(
    db: &mut PgConnection,
    name: &str,
    value: &str,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query(
        "INSERT INTO public.params(name,value) VALUES($1,$2)
         ON CONFLICT(name) DO UPDATE SET value=EXCLUDED.value
         WHERE params.value IS DISTINCT FROM EXCLUDED.value",
    )
    .bind(name)
    .bind(value)
    .execute(db)
    .await?
    .rows_affected() > 0)
}

/// Read a persisted public runtime value with the same normalization as Params.
pub(crate) fn normalized_runtime_value(name: &str, stored: Option<&str>) -> Option<String> {
    let parameter = definitions::find_parameter(name).filter(|parameter| !parameter.secret)?;
    let development = is_dev();
    parameter
        .normalize(stored.map(str::to_owned), development)
        .ok()
        .flatten()
        .or_else(|| parameter.normalize(None, development).ok().flatten())
}

/// Old administrable values could be stored as plaintext. Authenticated
/// envelopes are decoded, and unverified envelopes must never become credentials.
/// Internal secrets deliberately do not use this fallback.
pub(crate) fn reveal_managed_secret<'a>(
    encryption: &Encryption,
    stored: &'a str,
) -> Result<Cow<'a, str>, &'static str> {
    match encryption.decrypt(stored) {
        Ok(value) => Ok(Cow::Owned(value)),
        Err(error) if crypto::looks_encrypted(stored) => Err(error),
        Err(_) => Ok(Cow::Borrowed(stored)),
    }
}

pub async fn auth_key(pool: &PgPool, encryption: &Encryption) -> Result<String, DbAdminError> {
    let value = stored_value(pool, AUTH_SECRET_KEY).await?;
    reveal_auth_key(value.as_deref(), encryption)
}

pub async fn verify_existing_key(
    connection: &mut PgConnection,
    encryption: &Encryption,
) -> Result<(), DbAdminError> {
    if sqlx::query_scalar::<_, bool>("SELECT to_regclass('public.params') IS NOT NULL")
        .fetch_one(&mut *connection)
        .await?
    {
        let value = sqlx::query_scalar::<_, Option<String>>(
            "SELECT value FROM public.params WHERE name = $1",
        )
        .bind(AUTH_SECRET_KEY)
        .fetch_optional(connection)
        .await?;
        if let Some(value) = value {
            reveal_auth_key(value.as_deref(), encryption)?;
        }
    }
    Ok(())
}

pub(crate) fn reveal_auth_key(
    ciphertext: Option<&str>,
    encryption: &Encryption,
) -> Result<String, DbAdminError> {
    let ciphertext = ciphertext.ok_or(DbAdminError::Message(
        "The persistent signing key has no stored value",
    ))?;
    let key = encryption
        .decrypt(ciphertext)
        .map_err(DbAdminError::Message)?;
    if key.trim().chars().count() < 32 {
        return Err(DbAdminError::Message(
            "The persistent signing key is invalid",
        ));
    }
    Ok(key)
}

/// Installation must reject invalid persisted values before cleaning the
/// environment. Runtime reads can instead fall back to catalogue defaults.
pub(crate) fn validate_stored_preference(
    name: &str,
    value: Option<&str>,
    encryption: &Encryption,
    development: bool,
) -> Result<(), &'static str> {
    let parameter = definitions::find_parameter(name).ok_or("Unknown preference")?;
    let value = match value {
        Some(stored) if parameter.secret => Some(reveal_managed_secret(encryption, stored)?.into_owned()),
        other => other.map(str::to_owned),
    };
    parameter.normalize(value, development).map(|_| ())
}

pub async fn seed_defaults(
    connection: &mut PgConnection,
    encryption: &Encryption,
) -> Result<(), DbAdminError> {
    let stored = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM params WHERE name = $1 FOR UPDATE",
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
                "INSERT INTO params(name, value) VALUES ($1, $2) ON CONFLICT (name) DO NOTHING",
            )
            .bind(AUTH_SECRET_KEY)
            .bind(encryption.encrypt(&hex::encode(secret)))
            .execute(&mut *connection)
            .await?;
            let current =
                sqlx::query_scalar::<_, Option<String>>("SELECT value FROM params WHERE name = $1")
                    .bind(AUTH_SECRET_KEY)
                    .fetch_one(&mut *connection)
                    .await?;
            reveal_auth_key(current.as_deref(), encryption)?;
        }
    }
    merge_catalogue(connection, encryption).await?;
    Ok(())
}

async fn merge_catalogue(
    connection: &mut PgConnection,
    encryption: &Encryption,
) -> Result<(), DbAdminError> {
    let catalogue = definitions::catalogue();
    let names = catalogue
        .iter()
        .map(|parameter| parameter.name.as_str())
        .collect::<Vec<_>>();
    let existing = stored_values_in(&mut *connection, &names).await?;
    let development = is_dev();
    for parameter in catalogue {
        if matches!(
            parameter.name.as_str(),
            AUTH_SECRET_KEY | web_push::KEY_NAME
        ) {
            // Dedicated identities must not be synthesized or reset as normal
            // settings. The Web Push identity is checked before convergence.
            continue;
        }
        let current_digest = parameter.prompt_digest();
        if existing.contains_key(&parameter.name) {
            if let Some(digest) = current_digest {
                sqlx::query(
                    "UPDATE public.params SET default_digest = $2
                    WHERE name = $1 AND (value IS NULL OR default_digest IS NULL)
                      AND default_digest IS DISTINCT FROM $2",
                )
                .bind(&parameter.name)
                .bind(digest)
                .execute(&mut *connection)
                .await?;
            }
            continue;
        }
        let legacy = parameter
            .legacy_environment
            .then(|| std::env::var(&parameter.name).ok())
            .flatten()
            .filter(|value| !value.trim().is_empty());
        let value = parameter
            .normalize(legacy.or_else(|| parameter.default.clone()), development)
            .map_err(DbAdminError::Message)?
            .map(|value| {
                if parameter.secret {
                    encryption.encrypt(&value)
                } else {
                    value
                }
            });
        sqlx::query(
            "INSERT INTO public.params(name, value, default_digest) VALUES ($1, $2, $3)
            ON CONFLICT (name) DO NOTHING",
        )
        .bind(&parameter.name)
        .bind(value)
        .bind(current_digest)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

/// Resolve a configured prompt without exposing unrelated settings.
pub(crate) fn prompt_default(name: &str) -> Option<&'static str> {
    definitions::find_parameter(name)?.prompt_default()
}
