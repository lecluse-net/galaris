use std::sync::Arc;

use axum::http::StatusCode;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::super::{
    message_router::tests::token,
    profile_routes,
    push_delivery::tests::{Fixture, test_pool},
};
use crate::core::{
    http::AppState,
    params::{self, crypto::Encryption},
};

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_active_agents_require_live_dialogue_membership_and_an_active_turn() {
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
        "http://{}/api/chat/rooms/active-agents",
        listener.local_addr().unwrap()
    );
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, profile_routes().with_state(state))
            .await
            .unwrap()
    });
    let http = crate::app::llm::provider_resources::client().unwrap();
    let active = || async {
        let response = http.get(&url).bearer_auth(&token).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        response.json::<Vec<i32>>().await.unwrap()
    };
    assert!(active().await.is_empty());
    let round = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.conversation_rounds(id,room_id,status) VALUES($1,$2,'RUNNING')",
    )
    .bind(round)
    .bind(fixture.room)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(active().await, [agent]);
    fixture.grant("AGENT_MANAGE_ALL", false).await;
    assert!(active().await.is_empty());
    fixture.grant("AGENT_MANAGE_ALL", true).await;

    let mut tx = pool.begin().await.unwrap();
    let message = fixture.append(&mut tx, fixture.sender, false).await;
    let submission = Uuid::new_v4();
    sqlx::query(
        "WITH inserted_session AS (
           INSERT INTO public.deep_sessions(id,room_id,agent_id,requester_user_id,driver_code,target)
           VALUES(gen_random_uuid(),$1,$2,$3,'internal','{}') RETURNING id
         )
         INSERT INTO public.deep_submissions(id,session_id,message_id,state,last_sequence)
         SELECT $4,id,$5,'queued',0 FROM inserted_session",
    )
    .bind(fixture.room)
    .bind(agent)
    .bind(fixture.viewer)
    .bind(submission)
    .bind(message)
    .execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(active().await, [agent]);
    sqlx::query("UPDATE public.conversation_rounds SET status='WAITING_APPROVAL' WHERE id=$1")
        .bind(round)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(active().await, [agent]);
    sqlx::query("UPDATE public.deep_submissions SET stop_requested=true WHERE id=$1")
        .bind(submission)
        .execute(&pool)
        .await
        .unwrap();
    assert!(active().await.is_empty());

    sqlx::query("UPDATE public.conversation_rounds SET status='CLAIMED' WHERE id=$1")
        .bind(round)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(active().await, [agent]);
    sqlx::query("DELETE FROM public.messenger_room_users WHERE room_id=$1 AND user_id<>$2")
        .bind(fixture.room)
        .bind(fixture.sender)
        .execute(&pool)
        .await
        .unwrap();
    assert!(active().await.is_empty());
    fixture.grant("CHAT_ACCESS", false).await;
    assert_eq!(
        http.get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    server.abort();
    sqlx::query("DELETE FROM public.conversation_rounds WHERE id=$1")
        .bind(round)
        .execute(&pool)
        .await
        .unwrap();
}
