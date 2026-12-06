pub mod crypto;
mod definitions;
pub mod models;
pub mod privileges;
mod routes;

use sqlx::{PgConnection, PgPool};

use crate::core::dbadmin::DbAdminError;
use crypto::Encryption;
pub use routes::routes;

pub const AUTH_SECRET_KEY: &str = "AUTH_SECRET_KEY";
pub const ALLOW_USER_REGISTRATION: &str = "ALLOW_USER_REGISTRATION";

pub async fn stored_value(pool: &PgPool, name: &str) -> Result<Option<String>, sqlx::Error> {
    Ok(
        sqlx::query_scalar::<_, Option<String>>("SELECT value FROM params WHERE name = $1")
            .bind(name)
            .fetch_optional(pool)
            .await?
            .flatten(),
    )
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

fn reveal_auth_key(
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
    for parameter in definitions::PARAMETERS {
        sqlx::query(
            "INSERT INTO params(name, value) VALUES ($1, $2) ON CONFLICT (name) DO NOTHING",
        )
        .bind(parameter.name)
        .bind(parameter.default)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}
