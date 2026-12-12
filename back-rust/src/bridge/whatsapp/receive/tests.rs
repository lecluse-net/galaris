use super::*;
use crate::core::{database, settings::Settings};
use uuid::Uuid;

#[tokio::test]
async fn verifies_exact_payload_and_limits_stream_even_without_declared_length() {
    let secret = "synthetic-webhook-key";
    let raw = br#"{ "object":"whatsapp_business_account", "entry":[] }"#;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(raw);
    let mut headers = HeaderMap::new();
    let digest = hex::encode(mac.finalize().into_bytes());
    headers.insert("x-hub-signature-256", format!("sha256={digest}").parse().unwrap());
    assert_eq!(signed(secret, &headers, raw).unwrap().object, "whatsapp_business_account");
    assert_eq!(signed(secret, &headers, b"{}").err().unwrap().status(), StatusCode::UNAUTHORIZED);
    assert_eq!(signed("other", &headers, raw).err().unwrap().status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        bounded(&headers, Body::from(raw.to_vec()), raw.len() - 1).await.unwrap_err().status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let inbound = json!({"id":"msg","type":"text","from":"+1 (23)","text":{"body":"test"}});
    assert!(message::parse(&inbound, "abc").is_none());
    assert!(message::parse(&inbound, "1; 2, 1 23").is_some());
}

#[tokio::test]
#[ignore = "requires synchronized disposable Rust integration PostgreSQL"]
async fn postgres_whatsapp_push_replay_preserves_media_without_caption_and_contact_consent()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut db = pool.begin().await?;
    sqlx::query("UPDATE public.params SET value='[\"internal\",\"whatsapp\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&mut *db)
        .await?;
    let suffix = Uuid::new_v4().simple().to_string();
    let agent_id: i32 = sqlx::query_scalar(
        "WITH owner AS (
           INSERT INTO public.users(email,hashed_password,is_active)
           VALUES($1,'synthetic',true) RETURNING id
         ), title AS (
           INSERT INTO public.titles(label,gender) VALUES('Synthetic','N') RETURNING id
         )
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $2,owner.id,title.id,'Synthetic','Conversation' FROM owner CROSS JOIN title
         RETURNING id",
    )
    .bind(format!("wa-{suffix}@example.test"))
    .bind(format!("wa-{suffix}"))
    .fetch_one(&mut *db)
    .await?;
    let key = Encryption::from_master_key(Some("synthetic webhook encryption key fixture"), false)?;
    let service_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema,messenger_config,global_params)
         VALUES($1,'Synthetic WhatsApp','',$2,$3,$4) RETURNING id",
    )
    .bind(format!("wa-{suffix}"))
    .bind(json!({"params":{"token":{"type":"password"},"number":{"type":"string"}}}))
    .bind(json!({"service":"whatsapp","param_map":{"access_token":"token","phone_number_id":"number"},
        "settings":{"app_secret":key.encrypt("synthetic-signing-secret")}}))
    .bind(json!({"number":{"value":"800","forced":true},"token":{"value":key.encrypt("synthetic-api-token")},
        "allowed_phone_numbers":{"value":"123"}}))
    .fetch_one(&mut *db)
    .await?;
    let connection_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active) VALUES($1,$2,true) RETURNING id",
    )
    .bind(agent_id)
    .bind(service_id)
    .fetch_one(&mut *db)
    .await?;
    let scoped = Some(i64::from(service_id));
    assert_eq!(credential(&mut *db, Some(&key), scoped, true).await.unwrap(), "synthetic-signing-secret");
    let changes = std::collections::BTreeMap::from([("800".to_owned(), Vec::new())]);
    let mut resolved = accounts(&mut db, &key, scoped, &changes).await.unwrap();
    assert_eq!(resolved.len(), 1);
    let account = resolved.pop().unwrap();
    assert_eq!(account.scope.connection_id, connection_id);
    assert_eq!(account.allowed, "123");
    let value = json!({"contacts":[{"wa_id":"123","profile":{"name":"Fixture"}}],
        "messages":[
            {"id":"m1","type":"image","from":"+123","image":{"id":"a1","mime_type":"image/jpeg"}},
            {"id":"m2","type":"text","from":"+234","text":{"body":"ignored"}}
        ]});
    for _ in 0..2 {
        process(&mut db, &account, &value).await.unwrap();
    }
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT m.remote_message_id,f.external_identifier,r.status
         FROM public.messenger_messages m
         LEFT JOIN public.messenger_message_files l ON l.message_id=m.id
         LEFT JOIN public.messenger_files f ON f.id=l.file_id
         LEFT JOIN public.conversation_round_messages i ON i.message_id=m.id
         LEFT JOIN public.conversation_rounds r ON r.id=i.round_id
         WHERE m.connection_id=$1",
    )
    .bind(connection_id)
    .fetch_all(&mut *db)
    .await?;
    assert_eq!(rows, vec![("m1".to_owned(), "a1".to_owned(), "PAUSED".to_owned())]);
    db.rollback().await?;
    Ok(())
}
