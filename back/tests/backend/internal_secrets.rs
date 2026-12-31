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
    crate::signing_key::seed_defaults(&mut tx, &key).await?;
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
