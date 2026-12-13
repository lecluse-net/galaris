use super::*;
use crate::core::{database, settings::Settings};
use uuid::Uuid;

const GLOBAL: &str = "synthetic-global-token";
const LOCAL: &str = "synthetic-local-token";
const QUERY: &str = "hub.mode=subscribe&hub.challenge=meta%2Btest&hub.verify_token=synthetic-global-token";

#[test]
fn handshake_preserves_plain_text_and_rejects_bad_requests_before_comparing_tokens() {
    assert_eq!(challenge(QUERY, GLOBAL).unwrap(), "meta+test");
    for invalid in ["", "hub.mode=subscribe", "hub.mode=test&hub.challenge=1"] {
        assert_eq!(challenge(invalid, GLOBAL).unwrap_err().status(), StatusCode::BAD_REQUEST);
    }
    for token in ["wrong", "mauvais-é", ""] {
        let query = format!("{QUERY}&hub.verify_token={token}");
        assert_eq!(challenge(&query, GLOBAL).unwrap_err().status(), StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable Rust integration PostgreSQL"]
async fn postgres_whatsapp_verification_isolates_instance_and_service_tokens()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut db = pool.begin().await?;
    let key = Encryption::from_master_key(Some("synthetic webhook encryption key fixture"), false)?;
    sqlx::query("UPDATE public.params SET value=$1 WHERE name='MESSENGER_WHATSAPP_VERIFY_TOKEN'")
        .bind(key.encrypt(GLOBAL))
        .execute(&mut *db)
        .await?;
    sqlx::query("UPDATE public.params SET value='[\"internal\",\"whatsapp\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&mut *db)
        .await?;
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema,messenger_config)
         VALUES($1,'Synthetic WhatsApp','','{}',$2) RETURNING id",
    )
    .bind(format!("wa-{}", Uuid::new_v4().simple()))
    .bind(serde_json::json!({"service":"whatsapp","settings":{"verify_token":key.encrypt(LOCAL)}}))
    .fetch_one(&mut *db)
    .await?;
    let service = Some(i64::from(id));
    let local_query = QUERY.replace(GLOBAL, LOCAL);
    for (scope, query) in [(None, QUERY), (service, local_query.as_str())] {
        assert_eq!(verify(&mut *db, Some(&key), scope, Some(query)).await.unwrap(), "meta+test");
    }
    for (scope, query, expected) in [
        (None, local_query.as_str(), StatusCode::FORBIDDEN),
        (service, QUERY, StatusCode::FORBIDDEN),
        (Some(-1), QUERY, StatusCode::SERVICE_UNAVAILABLE),
    ] {
        assert_eq!(verify(&mut *db, Some(&key), scope, Some(query)).await.unwrap_err().status(), expected);
    }
    sqlx::query("UPDATE public.services SET messenger_config='{\"service\":\"telegram\"}' WHERE id=$1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    assert_eq!(verify(&mut *db, Some(&key), service, Some(QUERY)).await.unwrap_err().status(), StatusCode::SERVICE_UNAVAILABLE);
    sqlx::query("UPDATE public.params SET value='[\"internal\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&mut *db)
        .await?;
    for scope in [None, service] {
        assert_eq!(verify(&mut *db, Some(&key), scope, None).await.unwrap_err().status(), StatusCode::NOT_FOUND);
    }
    db.rollback().await?;
    Ok(())
}
