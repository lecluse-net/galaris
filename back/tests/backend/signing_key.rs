use super::*;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_signing_identity_survives_migration_and_rejects_wrong_keys()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = sqlx::PgPool::connect(&env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()").fetch_one(&pool).await?,
        "rust_test"
    );
    let key = Encryption::from_master_key(Some("synthetic migration master"), true)?;
    let wrong = Encryption::from_master_key(Some("synthetic unrelated master"), true)?;
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM public.params WHERE name=$1")
        .bind(AUTH_SECRET_KEY).execute(&mut *tx).await?;
    assert!(verify_signing_key(&mut tx, &key).await.is_err());
    assert!(params::stored_value_in(&mut *tx, AUTH_SECRET_KEY).await?.is_none());

    seed_defaults(&mut tx, &key).await?;
    let original = params::stored_value_in(&mut *tx, AUTH_SECRET_KEY).await?;
    verify_signing_key(&mut tx, &key).await?;
    seed_defaults(&mut tx, &key).await?;
    assert!(verify_signing_key(&mut tx, &wrong).await.is_err());
    assert!(seed_defaults(&mut tx, &wrong).await.is_err());
    assert!(params::stored_value_in(&mut *tx, AUTH_SECRET_KEY).await? == original);

    for invalid in [None, Some("synthetic-corrupt".to_owned()), Some(key.encrypt("short"))] {
        sqlx::query("UPDATE public.params SET value=$2 WHERE name=$1")
            .bind(AUTH_SECRET_KEY).bind(&invalid).execute(&mut *tx).await?;
        assert!(verify_signing_key(&mut tx, &key).await.is_err());
        assert!(seed_defaults(&mut tx, &key).await.is_err());
        assert!(params::stored_value_in(&mut *tx, AUTH_SECRET_KEY).await? == invalid);
    }
    tx.rollback().await?;
    Ok(())
}
