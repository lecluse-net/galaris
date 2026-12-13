use super::*;
use crate::app::chat::{history_router, message_router::tests::session_token};

/// Run the actual Chat consumer from the Process integration fixture, with
/// the emitted prompt and the assigned participant's live web session.
pub(crate) async fn exercise_decision(pool: &sqlx::PgPool, room: Uuid, id: Uuid, user: i32) {
    let (email, role): (String, i32) = sqlx::query_as(
        "SELECT u.email,a.role_id FROM users u JOIN assignments a ON a.user_id=u.id
         WHERE u.id=$1 AND a.is_default",
    )
    .bind(user)
    .fetch_one(pool)
    .await
    .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(pool, &encryption).await.unwrap();
    let bearer = session_token(pool, user, &email, role, &key).await;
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
    let get = async |suffix: &str| {
        let response = client
            .get(format!("{base}/{suffix}"))
            .bearer_auth(&bearer)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        response.json::<Value>().await.unwrap()
    };
    let path = format!("interactions/{id}");
    let answer = async |option: &str, expected: StatusCode| {
        let response = client
            .post(format!("{base}/{path}/answer"))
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
    let pending = get(&path).await;
    assert_eq!(pending["status"], "PENDING");
    assert_eq!(pending["free_text"], false);
    assert_eq!(pending["is_authorization"], false);
    assert_eq!(pending["can_answer"], true);
    assert_eq!(pending["options"][0]["id"], "true");
    assert_eq!(pending["options"][1]["id"], "false");
    assert_eq!(get("messages").await["items"][0]["interaction"], pending);
    let send: i32 = sqlx::query_scalar(
        "DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id=(
           SELECT id FROM privileges WHERE code='CHAT_SEND') RETURNING privilege_id",
    )
    .bind(role)
    .fetch_one(pool)
    .await
    .unwrap();
    answer("true", StatusCode::FORBIDDEN).await;
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) VALUES($1,$2)")
        .bind(role)
        .bind(send)
        .execute(pool)
        .await
        .unwrap();
    answer("approve", StatusCode::CONFLICT).await;

    let assign = async |recipient: i32| {
        sqlx::query("UPDATE messenger_interactions SET metadata=jsonb_set(metadata,'{assigned_user_id}',to_jsonb($2::integer)) WHERE id=$1")
            .bind(id).bind(recipient).execute(pool).await.unwrap();
    };
    assign(-1).await;
    answer("true", StatusCode::CONFLICT).await;
    assign(user).await;
    assert_eq!(get(&path).await, pending);

    let (first, replay) = tokio::join!(
        answer("true", StatusCode::OK),
        answer("true", StatusCode::OK)
    );
    assert_eq!(first, replay);
    assert_eq!(first["status"], "RESOLVED");
    assert_eq!(first["selected_option_id"], "true");
    assert_eq!(first["can_answer"], false);
    answer("false", StatusCode::CONFLICT).await;
    assert_eq!(get(&path).await, first);
    let history = get("messages").await;
    let items = history["items"].as_array().unwrap();
    assert!(items.iter().any(|message| message["interaction"] == first));
    let replies: Vec<_> = items
        .iter()
        .filter(|message| message["direction"] == "inbound")
        .collect();
    assert_eq!(replies.len(), 1);
    assert_eq!(
        replies[0]["interaction_answer"]["answer"],
        pending["options"][0]["label"]
    );
    server.abort();
}
