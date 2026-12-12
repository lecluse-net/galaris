use super::*;
use crate::{
    app::chat::{
        message_router::tests::token,
        push_delivery::tests::{Fixture, test_pool},
    },
    core::params::{self, crypto::Encryption},
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_chat_coexist_preview_requires_room_and_document_access() {
    let pool = test_pool().await;
    let member = Fixture::new(&pool).await;
    let room = member.room;
    let (email, agent): (String,i32) = sqlx::query_as(
        "SELECT u.email,m.agent_id FROM users u CROSS JOIN messenger_users m WHERE u.id=$1 AND m.id=$2",
    ).bind(member.viewer).bind(member.sender).fetch_one(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let message = member.append(&mut tx, member.sender, false).await;
    let live = Uuid::new_v4();
    let deleted = Uuid::new_v4();
    for (id, title, historical) in [(live, "Shared", false), (deleted, "Past", true)] {
        sqlx::query("INSERT INTO share_configs(id,resource_kind) VALUES($1,'document')")
            .bind(id)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("INSERT INTO documents(id,title,provider_code,resource_id,content_hash,share_id,
                     share_kind,content,owner_agent_id,content_profile_version,deleted_at)
                     VALUES($1,$2,'native',$1::uuid::text,'synthetic',$1,'document','<p>Preview</p>',$3,1,
                            CASE WHEN $4 THEN now() END)")
            .bind(id).bind(title).bind(agent).bind(historical).execute(&mut *tx).await.unwrap();
    }
    sqlx::query("UPDATE messenger_messages SET text=$2 WHERE id=$1")
        .bind(message)
        .bind(format!(
            "See (document://{live}). document://{deleted} document://{live} document://{}",
            Uuid::new_v4()
        ))
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let bearer = token(member.viewer, &email, member.role, &key);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/chat/rooms/{room}/messages",
        listener.local_addr().unwrap()
    );
    let app = super::super::coexist_routes().with_state(AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let read = |id: Uuid, query: &str| {
        client
            .get(format!("{base}/{id}/previews{query}"))
            .bearer_auth(&bearer)
            .send()
    };
    assert_eq!(
        read(message, "?agent_id=oops").await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        read(Uuid::new_v4(), "").await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        read(message, &format!("?agent_id={agent}"))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    member.grant("DOCUMENT_ACCESS", true).await;
    let entries = || async {
        read(message, "")
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Vec<Value>>()
            .await
            .unwrap()
    };
    let hidden = entries().await;
    assert_eq!(hidden.len(), 1);
    assert_eq!(hidden[0]["deleted"], true);
    assert_eq!(hidden[0]["title"], "Past");
    assert_eq!(hidden[0]["metadata"], json!({}));
    assert!(hidden[0]["content"].is_null());
    sqlx::query("UPDATE share_configs SET global_access=1 WHERE id=$1")
        .bind(live)
        .execute(&pool)
        .await
        .unwrap();
    let shown = entries().await;
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[0]["title"], "Shared");
    assert_eq!(shown[0]["content_format"], "html");
    assert_eq!(shown[0]["description"], "Preview");
    assert_eq!(shown[1], hidden[0]);
    member.grant("DOCUMENT_ACCESS", false).await;
    assert_eq!(entries().await, hidden);
    sqlx::query("UPDATE messenger_messages SET metadata=jsonb_build_object('conversation_output_pending',true) WHERE id=$1")
        .bind(message).execute(&pool).await.unwrap();
    assert_eq!(
        read(message, "").await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query("DELETE FROM messenger_room_users WHERE room_id=$1")
        .bind(room)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        read(message, "").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    server.abort();
    let _ = server.await;
}
