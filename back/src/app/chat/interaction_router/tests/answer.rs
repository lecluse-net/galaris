use super::*;
use crate::app::{
    chat::{history_router, message_router::tests::session_token},
    messenger::requests,
};

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_chat_permission_answer_is_atomic_and_replays_once_in_history() {
    let pool = test_pool().await;
    let member = Fixture::new(&pool).await;
    let room = member.room;
    let viewer = member.viewer;
    let email: String = sqlx::query_scalar("SELECT email FROM users WHERE id=$1")
        .bind(viewer)
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    // Use the canonical permission producer so the prompt and the decision
    // have exactly the bindings that the recipient receives in Chat.
    let agent: i32 = sqlx::query_scalar(
        "UPDATE agents SET user_id=$1 WHERE id=(SELECT agent_id FROM messenger_users WHERE id=$2)
         RETURNING id",
    )
    .bind(viewer)
    .bind(member.sender)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    for key in ["garden", "orchard"] {
        let pending = requests::request_permission(
            &mut tx,
            requests::Request {
                agent,
                manager: viewer,
                key,
                language: "fr",
                question: "Consulter le calendrier de floraison ?",
                always: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(pending, None);
    }
    let mut choice = async |key: &str| {
        sqlx::query_scalar::<_, Uuid>(
            "SELECT interaction_id FROM permission_decisions WHERE agent_id=$1
             AND approver_user_id=$2 AND permission_key=$3 AND deleted_at IS NULL",
        )
        .bind(agent)
        .bind(viewer)
        .bind(key)
        .fetch_one(&mut *tx)
        .await
        .unwrap()
    };
    let id = choice("garden").await;
    let expired = choice("orchard").await;
    sqlx::query(
        "UPDATE messenger_interactions SET expires_at=now()-interval '1 minute' WHERE id=$1",
    )
    .bind(expired)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    member.grant("AGENT_MANAGE_ALL", false).await;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let bearer = session_token(&pool, viewer, &email, member.role, &key).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/chat/rooms/{room}",
        listener.local_addr().unwrap()
    );
    let app = history_router::routes().with_state(AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let answer = async |interaction: Uuid, option: &str, expected: StatusCode| {
        let response = client
            .post(format!("{base}/interactions/{interaction}/answer"))
            .bearer_auth(&bearer)
            .json(&json!({"option_id":option}))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.json::<Value>().await.unwrap();
        assert_eq!(status, expected, "{body}");
        body
    };
    let read = async |path: &str| {
        client
            .get(format!("{base}/{path}"))
            .bearer_auth(&bearer)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let prompt = format!("interactions/{id}");
    answer(id, "allow", StatusCode::FORBIDDEN).await;
    member.grant("CHAT_SEND", true).await;
    answer(id, "allow", StatusCode::CONFLICT).await;
    member.grant("PERMISSION_DECIDE", true).await;
    answer(Uuid::new_v4(), "allow", StatusCode::NOT_FOUND).await;
    answer(expired, "allow", StatusCode::CONFLICT).await;
    answer(id, "unknown", StatusCode::CONFLICT).await;
    let pending = read(&prompt).await;
    assert_eq!(pending["can_answer"], true);
    let selected = pending["options"]
        .as_array()
        .unwrap()
        .iter()
        .find(|option| option["id"] == "allow")
        .unwrap();
    let permission = async |name: &str| {
        let mut tx = pool.begin().await.unwrap();
        let result = requests::decision(&mut tx, agent, viewer, name)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        result
    };
    assert_eq!(permission("garden").await, None);
    assert_eq!(permission("orchard").await, None);

    let (resolved, retry) = tokio::join!(
        answer(id, "allow", StatusCode::OK),
        answer(id, "allow", StatusCode::OK)
    );
    assert_eq!(resolved, retry);
    assert_eq!(resolved["status"], "RESOLVED");
    assert_eq!(resolved["selected_option_id"], "allow");
    assert_eq!(resolved["can_answer"], false);
    answer(id, "deny", StatusCode::CONFLICT).await;
    assert_eq!(read(&prompt).await, resolved);
    assert_eq!(permission("garden").await, Some(true));
    let history = read("messages").await;
    let items = history["items"].as_array().unwrap();
    let original = items
        .iter()
        .find(|m| m["interaction"]["id"] == json!(id))
        .unwrap();
    assert_eq!(original["interaction"], resolved);
    let replies: Vec<_> = items
        .iter()
        .filter(|m| m["direction"] == "inbound")
        .collect();
    assert_eq!(replies.len(), 1);
    let reply = replies[0];
    assert_eq!(
        reply["interaction_answer"],
        json!({
            "title":resolved["title"],"reference":resolved["reference"],"answer":selected["label"]
        })
    );
    assert_eq!(reply["reply_to"], original["external_id"]);
    assert_eq!(reply["sender"]["external_id"], format!("user:{viewer}"));
    assert!(!history.to_string().contains("permission_decision_id"));

    let stored: (i64, i64) = sqlx::query_as(
        "SELECT count(*),count(*) FILTER(WHERE remote_message_id=$2 AND requester_user_id=$3
          AND status='admitted' AND deleted_at IS NULL)
         FROM messenger_messages WHERE messenger_room_id=$1 AND direction='inbound'",
    )
    .bind(room)
    .bind(format!("interaction:{id}:answer"))
    .bind(viewer)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored, (1, 1));
    server.abort();
}
