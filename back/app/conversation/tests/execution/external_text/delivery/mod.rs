use std::{
    error::Error,
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    extract::{Request, State},
    routing::post,
};
use serde_json::json;

use super::*;
use crate::{
    app::conversation::external_text_admission::{
        Admission, admit_observed_text,
        tests::{fixture, receive},
    },
    bridge::telegram::live::POLLING_PEER,
    core::{crypto::Encryption, settings::Settings},
};

type Sends = Arc<Mutex<Vec<Value>>>;

async fn bot(State(sends): State<Sends>, request: Request) -> Json<Value> {
    let path = request.uri().path().to_owned();
    let result = if path.ends_with("/getMe") {
        json!({"id":507,"is_bot":true,"first_name":"Synthetic","username":"ProofBot"})
    } else {
        assert!(path.ends_with("/sendMessage"));
        let bytes = axum::body::to_bytes(request.into_body(), 32768)
            .await
            .unwrap();
        let data: Value = serde_json::from_slice(&bytes).unwrap();
        sends.lock().unwrap().push(data.clone());
        if data["text"] == "Uncertain synthetic receipt" {
            return Json(json!({"ok":true,"result":{}}));
        }
        json!({"chat":{"id":72},"message_id":2,"date":chrono::Utc::now().timestamp(),
            "from":{"id":507,"is_bot":true}})
    };
    Json(json!({"ok":true,"result":result}))
}

#[tokio::test]
#[ignore = "requires synchronized disposable Rust integration PostgreSQL"]
async fn postgres_telegram_delivery_rechecks_authority_and_never_resends_unknown_effects()
-> Result<(), Box<dyn Error>> {
    crate::subscribe_response_events();
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let key = Arc::new(Encryption::from_master_key(
        Some("synthetic delivery test master key only"),
        false,
    )?);
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key.clone()),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let sends = Sends::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}/", listener.local_addr()?);
    let router = Router::new().fallback(post(bot)).with_state(sends.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let mut db = pool.begin().await?;
    let channels: String = sqlx::query_scalar(
        "SELECT value FROM public.params WHERE name='MESSENGER_ENABLED_CHANNELS' FOR UPDATE",
    )
    .fetch_one(&mut *db)
    .await?;
    sqlx::query("UPDATE public.params SET value='[\"internal\",\"telegram\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&mut *db).await?;
    let (broken, unreadable, _) = fixture(&mut db, &pool, &key).await?;
    // Both receipts agree on the digest but the referenced result is absent.
    sqlx::query(
        "UPDATE public.llm_inference_attempts t SET result=jsonb_set(result,'{run_file}',to_jsonb(repeat('0',64)))
         FROM public.conversation_round_attempts a WHERE a.round_id=$1 AND t.inference_id=a.id",
    )
    .bind(unreadable)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "UPDATE public.conversation_rounds
         SET execution_result=jsonb_set(execution_result,'{native_result,digest}',to_jsonb(repeat('0',64)))
         WHERE id=$1",
    )
    .bind(unreadable)
    .execute(&mut *db)
    .await?;
    let (active, success, anchor) = fixture(&mut db, &pool, &key).await?;
    let (revoked, denied, _) = fixture(&mut db, &pool, &key).await?;
    let (lost, expired, _) = fixture(&mut db, &pool, &key).await?;
    let (ambiguous, uncertain, _) = fixture(&mut db, &pool, &key).await?;
    let (scope, old, original) = fixture(&mut db, &pool, &key).await?;
    let additional = receive(&mut db, scope, Some(1), 2, "72").await?;
    let Admission::Frozen { round: next } = admit_observed_text(&mut db, scope, additional).await?
    else {
        panic!("expected a new frozen round")
    };
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(revoked.connection_id)
        .execute(&mut *db)
        .await?;
    sqlx::query("UPDATE public.conversation_rounds SET effect_started=true,lease_owner=$2,lease_token=gen_random_uuid(),
        delivery_state='SENDING',lease_expires_at=clock_timestamp()-interval '1 minute' WHERE id=$1")
        .bind(expired).bind(super::super::Channel::from_platform("telegram").unwrap().owner).execute(&mut *db).await?;
    sqlx::query("UPDATE public.conversation_rounds SET execution_result=jsonb_build_object(
        'success',true,'result','Uncertain synthetic receipt','text','Uncertain synthetic receipt') WHERE id=$1")
        .bind(uncertain).execute(&mut *db).await?;
    db.commit().await?;

    let outcome = POLLING_PEER
        .scope(origin, async {
            let isolated = one(&state, Some(unreadable)).await?
                && !one(&state, Some(unreadable)).await?;
            let (a, b) = tokio::join!(one(&state, Some(success)), one(&state, Some(success)));
            let claimed = a? ^ b?;
            let mut stable = isolated && !one(&state, Some(success)).await?;
            for round in [denied, expired, uncertain, old] {
                stable &= one(&state, Some(round)).await? && !one(&state, Some(round)).await?;
            }
            let mut merged = pool.begin().await?;
            stable &= super::super::binding::capture(&mut merged, &key, next)
                .await
                .is_ok();
            merged.rollback().await?;
            Ok::<_, sqlx::Error>((claimed, stable))
        })
        .await;
    server.abort();
    sqlx::query("UPDATE public.params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(channels)
        .execute(&pool)
        .await?;
    let accounts = [broken, active, lost, ambiguous, scope].map(|s| s.connection_id);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=ANY($1)")
        .bind(accounts.as_slice())
        .execute(&pool)
        .await?;
    assert_eq!(outcome?, (true, true));
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT last_error IS NOT NULL AND lease_owner IS NULL AND lease_expires_at IS NULL
         FROM public.conversation_rounds WHERE id=$1",
    ).bind(unreadable).fetch_one(&pool).await?);
    {
        let calls = sends.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["chat_id"], 72);
        assert_eq!(calls[0]["text"], "Synthetic Telegram response");
        assert_eq!(calls[0]["reply_parameters"]["message_id"], 1);
        assert_eq!(calls[1]["text"], "Uncertain synthetic receipt");
    }
    for (id, delivery, effect) in [
        (unreadable, "SKIPPED", false),
        (success, "DELIVERED", true),
        (denied, "SKIPPED", false),
        (expired, "UNKNOWN", true),
        (uncertain, "UNKNOWN", true),
        (old, "SKIPPED", false),
    ] {
        let row: (String, bool, bool, bool) = sqlx::query_as(
            "SELECT delivery_state,effect_started,lease_token IS NULL,
                NOT EXISTS(SELECT FROM public.conversation_round_messages WHERE round_id=$1
                  AND role='input' AND consumed_at IS NULL)
             FROM public.conversation_rounds WHERE id=$1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(row, (delivery.to_owned(), effect, true, id != old));
    }
    let output:(String,String)=sqlx::query_as(
        "SELECT m.remote_message_id,m.metadata->'rust_external_delivery/v1'->>'anchor'
         FROM public.conversation_round_messages l JOIN public.messenger_messages m ON m.id=l.message_id
         WHERE l.round_id=$1 AND l.role='output' AND m.status='sent'")
        .bind(success).fetch_one(&pool).await?;
    assert_eq!(output, ("72:2".to_owned(), anchor.to_string()));
    let merged:Vec<Uuid>=sqlx::query_scalar(
        "SELECT l.message_id FROM public.conversation_round_messages l JOIN public.messenger_messages m ON m.id=l.message_id
         WHERE l.round_id=$1 AND m.metadata->>'rust_external_admitted_round'=$1::uuid::text
           AND l.role='input' AND l.consumed_at IS NULL ORDER BY l.sequence")
        .bind(next).fetch_all(&pool).await?;
    assert_eq!(merged, vec![original, additional]);
    Ok(())
}
