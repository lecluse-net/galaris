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
async fn postgres_chat_coexist_message_topic_checks_live_membership_and_manual_following_scope() {
    let pool = test_pool().await;
    let member = Fixture::new(&pool).await;
    let room = member.room;
    let (email, agent): (String,i32) = sqlx::query_as(
        "SELECT u.email,m.agent_id FROM users u CROSS JOIN messenger_users m WHERE u.id=$1 AND m.id=$2",
    ).bind(member.viewer).bind(member.sender).fetch_one(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let mut messages = Vec::new();
    for _ in 0..5 {
        messages.push(member.append(&mut tx, member.sender, false).await);
    }
    tx.commit().await.unwrap();
    // Equal timestamps exercise the journal's UUID tie-break. An intervening
    // assigned message and a deleted message cannot join the unclassified set.
    messages.sort();
    let assigned = Uuid::new_v4();
    let target = Uuid::new_v4();
    sqlx::query("INSERT INTO topics(id,title) VALUES($1,'Manual'),($2,'New topic')")
        .bind(assigned)
        .bind(target)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE messenger_messages SET created_at=now(),
        topic_id=CASE WHEN id=$2 THEN $3 END, topic_overridden=(id=$2),
        deleted_at=CASE WHEN id=$4 THEN now() END WHERE messenger_room_id=$1",
    )
    .bind(room)
    .bind(messages[2])
    .bind(assigned)
    .bind(messages[3])
    .execute(&pool)
    .await
    .unwrap();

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
    let patch = |id: Uuid, query: &str, body: Value| {
        client
            .patch(format!("{base}/{id}/topic{query}"))
            .bearer_auth(&bearer)
            .json(&body)
            .send()
    };
    let change = json!({"topic_id":target,"scope":"following_same_topic"});
    let request = |query: &str| patch(messages[1], query, change.clone());
    assert_eq!(request("").await.unwrap().status(), StatusCode::FORBIDDEN);
    member.grant("TOPIC_EDIT", true).await;
    member.grant("CHAT_ACCESS", false).await;
    for query in ["?agent_id=oops", "?agent_id=0"] {
        assert_eq!(
            request(query).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert_eq!(
        patch(messages[1], "", json!({"topic_id":Uuid::new_v4()}))
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        patch(messages[1], "", json!({"topic_id":null}))
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        patch(messages[3], "", change.clone())
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let delegated = format!("?agent_id={agent}");
    assert_eq!(
        request(&delegated).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let mut notices = sqlx::postgres::PgListener::connect_with(&pool)
        .await
        .unwrap();
    notices.listen("galaris_realtime").await.unwrap();
    let (first, retry) = tokio::join!(request(""), request(""));
    let mut counts = Vec::new();
    for result in [first, retry] {
        let response = result
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        counts.push(response["updated_messages"].as_u64().unwrap());
    }
    counts.sort();
    assert_eq!(counts, [0, 2]);
    let notice = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let item = notices.recv().await.unwrap();
            let event: Value = serde_json::from_str(item.payload()).unwrap();
            if event["name"] == "chat.message" && event["data"]["room_id"] == json!(room) {
                break event;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(notice["room"], format!("ChatRoom:{room}"));
    assert_eq!(
        notice["data"],
        json!({"room_id":room,"message_id":messages[1],"is_new":false})
    );
    let rows = sqlx::query_as::<_,(Option<Uuid>,bool)>(
        "SELECT topic_id,topic_overridden FROM messenger_messages WHERE messenger_room_id=$1 ORDER BY created_at,id",
    ).bind(room).fetch_all(&pool).await.unwrap();
    assert_eq!(
        rows,
        [
            (None, false),
            (Some(target), true),
            (Some(assigned), true),
            (None, false),
            (Some(target), true)
        ]
    );

    // Impersonation requires both current management and an AI membership,
    // but no separate personal membership of the operator.
    sqlx::query("DELETE FROM messenger_room_users WHERE room_id=$1 AND user_id<>$2")
        .bind(room)
        .bind(member.sender)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(request("").await.unwrap().status(), StatusCode::FORBIDDEN);
    member.grant("CHAT_IMPERSONATE", true).await;
    let single = || patch(messages[0], &delegated, json!({"topic_id":assigned}));
    assert_eq!(
        single().await.unwrap().json::<Value>().await.unwrap(),
        json!({"updated_messages":1})
    );
    member.grant("AGENT_MANAGE_ALL", false).await;
    assert_eq!(single().await.unwrap().status(), StatusCode::FORBIDDEN);
    member.grant("AGENT_MANAGE_ALL", true).await;
    sqlx::query("DELETE FROM messenger_room_users WHERE room_id=$1")
        .bind(room)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(single().await.unwrap().status(), StatusCode::FORBIDDEN);
    server.abort();
    let _ = server.await;
}
