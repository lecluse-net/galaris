//! Last read-only installation check before the host removes obsolete .env
//! entries. This command never creates a key or repairs a missing preference.
use super::{DbAdminError, Encryption, PgPool, Settings, params};
use sqlx::{Postgres, Transaction};

const PREFERENCES: &[&str] = &[
    "LOGFIRE_TOKEN",
    "BROWSER_SESSION_TTL_SECONDS",
    "BROWSER_MAX_SESSIONS",
    "MESSENGER_MAX_INLINE_MB",
    "PYDANTIC_AI_BINARY_INPUT_MAX_BYTES",
];

pub(crate) async fn verify(pool: &PgPool, settings: &Settings) -> Result<(), DbAdminError> {
    let encryption = Encryption::from_master_key(
        settings.encryption_master_key.as_deref(),
        settings.is_dev(),
    )
    .map_err(DbAdminError::Message)?;
    let token = tokio::fs::read_to_string("/run/galaris-browser/token")
        .await
        .map_err(|error| {
            DbAdminError::Plan(format!("Cannot read shared browser credential ({:?})", error.kind()))
        })?;
    check_browser_token(&token)?;
    let mut tx = pool.begin().await?;
    verify_persisted(&mut tx, &encryption, settings.is_dev()).await?;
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
mod tests {
    use super::*;
    use sqlx::Acquire;

    #[test]
    fn internal_secrets_browser_credential_requires_32_characters() {
        let short = format!(" {}\n", "a".repeat(31));
        let error = check_browser_token(&short).unwrap_err();
        assert!(!error.to_string().contains(short.trim()));
        assert!(check_browser_token(&format!("{}\n", "a".repeat(32))).is_ok());
    }

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL rust_test"]
    async fn postgres_dbadmin_internal_secrets_preserve_identity_and_reject_bad_preferences()
    -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()").fetch_one(&pool).await?,
            "rust_test"
        );
        let key = Encryption::from_master_key(Some("synthetic secrets verification"), true)?;
        let mut tx = pool.begin().await?;
        // Simulate first installation without touching committed credentials.
        sqlx::query("DELETE FROM public.chat_push_subscriptions").execute(&mut *tx).await?;
        sqlx::query("DELETE FROM public.params WHERE name IN ('WEB_PUSH_VAPID_KEYS','AUTH_SECRET_KEY') OR name=ANY($1)")
            .bind(PREFERENCES).execute(&mut *tx).await?;
        params::seed_defaults(&mut tx, &key).await?;
        assert!(verify_persisted(&mut tx, &key, false).await.is_err());
        assert!(params::stored_value_in(&mut *tx, "WEB_PUSH_VAPID_KEYS").await?.is_none());
        params::web_push::prepare_startup(&mut tx, &key).await?;
        let names = ["AUTH_SECRET_KEY", "WEB_PUSH_VAPID_KEYS"];
        let initial = params::stored_values_in(&mut *tx, &names).await?;
        verify_persisted(&mut tx, &key, false).await?;
        params::web_push::prepare_startup(&mut tx, &key).await?;
        verify_persisted(&mut tx, &key, false).await?;
        assert!(initial == params::stored_values_in(&mut *tx, &names).await?);
        for (name, value) in [
            ("AUTH_SECRET_KEY", Some(key.encrypt("short"))),
            ("WEB_PUSH_VAPID_KEYS", None),
            ("LOGFIRE_TOKEN", Some(key.encrypt("synthetic invalid value"))),
            ("BROWSER_MAX_SESSIONS", Some("0".into())),
            ("BROWSER_SESSION_TTL_SECONDS", Some("1".into())),
            ("MESSENGER_MAX_INLINE_MB", Some("bad".into())),
            ("PYDANTIC_AI_BINARY_INPUT_MAX_BYTES", Some("-1".into())),
        ] {
            let mut probe = tx.begin().await?;
            sqlx::query("UPDATE public.params SET value=$2 WHERE name=$1")
                .bind(name).bind(&value).execute(&mut *probe).await?;
            let error = verify_persisted(&mut probe, &key, false).await.unwrap_err();
            assert!(!error.to_string().contains("synthetic invalid value"));
            assert!(params::stored_value_in(&mut *probe, name).await? == value);
            probe.rollback().await?;
        }
        sqlx::query("DELETE FROM public.params WHERE name='LOGFIRE_TOKEN'").execute(&mut *tx).await?;
        assert!(verify_persisted(&mut tx, &key, false).await.is_err());
        tx.rollback().await?;
        Ok(())
    }
}
