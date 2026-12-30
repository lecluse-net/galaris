use std::sync::Arc;

use super::*;
use crate::{
    app::chat::{
        history_router::tests::get_during_write,
        message_router::tests::token,
        push_delivery::tests::{Fixture, test_pool},
    },
    core::params::{self, crypto::Encryption},
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_speech_status_requires_authorship_and_live_voice_access() {
    let pool = test_pool().await;
    let fixture = Fixture::new(&pool).await;
    let agent: i32 = sqlx::query_scalar("SELECT agent_id FROM public.messenger_users WHERE id=$1")
        .bind(fixture.sender)
        .fetch_one(&pool)
        .await
        .unwrap();
    let email: String = sqlx::query_scalar("SELECT email FROM public.users WHERE id=$1")
        .bind(fixture.viewer)
        .fetch_one(&pool)
        .await
        .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let token = token(fixture.viewer, &email, fixture.role, &key);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/chat/rooms/{}/speech/status",
        listener.local_addr().unwrap(),
        fixture.room
    );
    let delegated = format!("{url}?agent_id={agent}");
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap()
    });
    let http = crate::app::llm::provider_resources::client().unwrap();
    let status = |uri: String| {
        let request = http.get(uri).bearer_auth(&token);
        async move {
            let response = request.send().await.unwrap();
            (response.status(), response.json::<Value>().await.unwrap())
        }
    };
    let empty = (StatusCode::OK, json!({"available_agent_ids":[]}));
    let available = (StatusCode::OK, json!({"available_agent_ids":[agent]}));
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,base_url,provider_type,is_active)
         VALUES($1,'https://example.invalid','elevenlabs',true) RETURNING id",
    )
    .bind(format!("speech-{}", fixture.room.simple()))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH voice AS (
             INSERT INTO public.llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
             VALUES($1,$2,'synthetic','Synthetic voice','speech','[\"speech\"]') RETURNING id
         )
         UPDATE public.agents SET voice='tts:'||voice.id::text FROM voice WHERE agents.id=$3",
    )
    .bind(provider).bind(format!("speech-{agent}")).bind(agent)
    .execute(&pool).await.unwrap();
    assert_eq!(status(url.clone()).await, empty);
    let mut tx = pool.begin().await.unwrap();
    let message = fixture.append(&mut tx, fixture.sender, true).await;
    sqlx::query(
        "UPDATE public.messenger_messages SET metadata=jsonb_build_object('sender_id',$2::text) WHERE id=$1",
    )
    .bind(message).bind(format!("agent:{agent}")).execute(&mut *tx).await.unwrap();
    // The status snapshot starts before the author becomes visible and waits
    // on the room. A fresh authorized read must see the committed message.
    sqlx::query("UPDATE public.messenger_rooms SET label=label WHERE id=$1")
        .bind(fixture.room)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        get_during_write(&pool, tx, status(url.clone())).await,
        available
    );
    assert_eq!(status(delegated.clone()).await.0, StatusCode::FORBIDDEN);
    fixture.grant("CHAT_IMPERSONATE", true).await;
    assert_eq!(status(delegated.clone()).await, available);
    fixture.grant("AGENT_MANAGE_ALL", false).await;
    assert_eq!(status(delegated).await.0, StatusCode::FORBIDDEN);
    assert_eq!(status(url.clone()).await, empty);
    fixture.grant("AGENT_MANAGE_ALL", true).await;
    for (kind, active, expected) in [
        ("openai_compatible", false, &empty),
        ("openai_compatible", true, &available),
        ("unsupported", true, &empty),
    ] {
        sqlx::query("UPDATE public.llm_providers SET provider_type=$2,is_active=$3 WHERE id=$1")
            .bind(provider)
            .bind(kind)
            .bind(active)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(&status(url.clone()).await, expected);
    }
    fixture.grant("CHAT_ACCESS", false).await;
    assert_eq!(status(url).await.0, StatusCode::FORBIDDEN);
    server.abort();
}
