use std::sync::Arc;

use super::*;
use crate::{
    app::{
        chat::{
            message_router::tests::token,
            push_delivery::tests::{Fixture, test_pool},
        },
        messenger::native_resources::image_fixture::publish_image,
    },
    core::params::{self, crypto::Encryption},
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin and the synthetic file store"]
async fn postgres_chat_historical_file_requires_live_owner_for_rename_and_preserves_read_access() {
    let pool = test_pool().await;
    let room = Fixture::new(&pool).await;
    let (connection, agent): (i32, i32) = sqlx::query_as(
        "SELECT c.id,c.agent_id FROM messenger_rooms r JOIN connections c ON c.id=r.connection_id
         WHERE r.id=$1",
    )
    .bind(room.room)
    .fetch_one(&pool)
    .await
    .unwrap();
    let root = configured_file_root().unwrap();
    let uri = publish_image(&pool, &root, room.room, room.viewer, connection).await;
    let file: Uuid = uri.rsplit('/').next().unwrap().parse().unwrap();
    // Python stores quoted provider locators in file_aliases. History must
    // resolve that exact alias even when the locator contains a slash.
    sqlx::query("UPDATE messenger_rooms SET external_id=$2 WHERE id=$1")
        .bind(room.room)
        .bind(format!("historical/{}", room.room))
        .execute(&pool)
        .await
        .unwrap();
    let alias = format!("chat://historical%2F{}/{file}", room.room);
    sqlx::query("UPDATE file_aliases SET uri=$2 WHERE uri=$1")
        .bind(uri)
        .bind(&alias)
        .execute(&pool)
        .await
        .unwrap();
    let email: String = sqlx::query_scalar("SELECT email FROM users WHERE id=$1")
        .bind(room.viewer)
        .fetch_one(&pool)
        .await
        .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let bearer = token(room.viewer, &email, room.role, &key);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/chat/rooms/{}",
        listener.local_addr().unwrap(),
        room.room
    );
    let endpoint = format!("{url}/files/{file}");
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    };
    let router = rename_routes()
        .route(PATH, get(download))
        .route(
            "/api/chat/rooms/{room_id}/messages",
            get(super::super::messages::read::<false>),
        )
        .with_state(state);
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let http = crate::app::llm::provider_resources::client().unwrap();
    let patch = |name: &str| {
        http.patch(&endpoint)
            .bearer_auth(&bearer)
            .json(&json!({"name":name}))
            .send()
    };
    let personal = || http.get(&endpoint).bearer_auth(&bearer).send();
    let managed = || {
        http.get(format!("{endpoint}?agent_id={agent}"))
            .bearer_auth(&bearer)
            .send()
    };

    assert_eq!(
        patch("blocked.png").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(managed().await.unwrap().status(), StatusCode::FORBIDDEN);
    room.grant("CHAT_IMPERSONATE", true).await;
    assert_eq!(managed().await.unwrap().status(), StatusCode::OK);
    room.grant("CHAT_SEND", true).await;
    let mut notices = sqlx::postgres::PgListener::connect_with(&pool)
        .await
        .unwrap();
    notices.listen("galaris_realtime").await.unwrap();
    let response = patch("source.py")
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(response.json::<Value>().await.unwrap()["name"], "source.py");
    let notice = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let item = notices.recv().await.unwrap();
            let event: Value = serde_json::from_str(item.payload()).unwrap();
            if event["name"] == "chat.message" && event["data"]["room_id"] == json!(room.room) {
                break event;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(notice["room"], format!("ChatRoom:{}", room.room));
    assert_eq!(notice["data"]["is_new"], false);
    let page: Value = http
        .get(format!("{url}/messages"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let attachment = &page["items"][0]["files"][0];
    assert_eq!(attachment["uri"], alias);
    assert_eq!(attachment["name"], "source.py");
    room.grant("AGENT_MANAGE_ALL", false).await;
    assert_eq!(managed().await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(
        patch("blocked.png").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let historical = personal().await.unwrap().error_for_status().unwrap();
    assert_eq!(
        historical.headers()["content-type"],
        "text/plain; charset=utf-8"
    );
    assert_eq!(
        historical.headers()["content-security-policy"],
        "sandbox; default-src 'none'"
    );
    room.grant("AGENT_MANAGE_ALL", true).await;
    sqlx::query("UPDATE messenger_room_users SET role='member' WHERE room_id=$1 AND role='owner'")
        .bind(room.room)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        patch("blocked.png").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(personal().await.unwrap().status(), StatusCode::OK);
    // A personal history grant cannot stand in for the selected agent, or vice versa.
    sqlx::query("DELETE FROM file_user_access WHERE file_id=$1 AND user_id=$2")
        .bind(file).bind(room.viewer).execute(&pool).await.unwrap();
    assert_eq!(personal().await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(managed().await.unwrap().status(), StatusCode::OK);
    sqlx::query("SELECT refresh_file_access(ARRAY[$1::uuid])")
        .bind(file).execute(&pool).await.unwrap();
    assert_eq!(personal().await.unwrap().status(), StatusCode::OK);
    room.grant("CHAT_ACCESS", false).await;
    assert_eq!(personal().await.unwrap().status(), StatusCode::FORBIDDEN);
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT updated_by=$2 AND updated_at IS NOT NULL AND name='source.py' FROM files WHERE id=$1",
    ).bind(file).bind(room.viewer).fetch_one(&pool).await.unwrap());
    server.abort();
}
