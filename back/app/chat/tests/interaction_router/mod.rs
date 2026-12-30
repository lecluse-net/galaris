use super::*;
use crate::{
    app::chat::{
        message_router::tests::token,
        push_delivery::tests::{Fixture, test_pool},
    },
    core::params::{self, crypto::Encryption},
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

mod answer;
pub(super) mod decision;
mod mail;
mod mcp_apps;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_chat_interaction_keeps_private_choices_scoped_and_rechecks_decision_rights() {
    let pool = test_pool().await;
    let member = Fixture::new(&pool).await;
    let room = member.room;
    let (email, agent): (String,i32) = sqlx::query_as(
        "SELECT u.email,m.agent_id FROM users u CROSS JOIN messenger_users m WHERE u.id=$1 AND m.id=$2",
    ).bind(member.viewer).bind(member.sender).fetch_one(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let message = member.append(&mut tx, member.sender, false).await;
    let id = Uuid::new_v4();
    let reference = id.simple().to_string()[..12].to_owned();
    sqlx::query(
        "INSERT INTO messenger_interactions(id,reference,kind,agent_id,connection_id,service_id,
            room_id,user_id,title,body,options,metadata,prompt_message_id,processing_token)
         SELECT $1,$2,'tool_action_authorization',c.agent_id,c.id,c.service_id,r.id::text,
            'user:'||$4::integer::text,'Example','Plain text',$5,$6,$7,gen_random_uuid()
         FROM messenger_rooms r JOIN connections c ON c.id=r.connection_id WHERE r.id=$3",
    ).bind(id).bind(&reference).bind(room).bind(member.viewer)
        .bind(json!([{"id":"ok","label":"Allow","aliases":["private alias"],"payload":{"token":1}}]))
        .bind(json!({"_body_html":"<p>Preview</p>","_authorization_process_diagram":{"nodes":[]},"internal":"not public"}))
        .bind(message.to_string()).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let bearer = token(member.viewer, &email, member.role, &key);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/chat/rooms/{room}",
        listener.local_addr().unwrap()
    );
    let app = crate::app::chat::profile_routes()
        .merge(crate::app::chat::history_router::history_routes())
        .with_state(AppState {
            pool: pool.clone(),
            encryption: Some(encryption),
            shutdown: CancellationToken::new(),
            secure_cookies: false,
        });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let path = format!("interactions/{id}");
    let get = async |suffix: &str, status: StatusCode| {
        let response = client
            .get(format!("{base}/{suffix}"))
            .bearer_auth(&bearer)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        response.json::<Value>().await.unwrap()
    };
    let restricted = get(&path, StatusCode::OK).await;
    assert_eq!(
        restricted,
        json!({
            "id":id,"reference":reference,"title":"Example","body":"Plain text",
            "body_html":null,"process_diagram":null,"options":[{"id":"ok","label":"Allow"}],
            "free_text":false,"status":"PENDING","expires_at":null,"selected_option_id":null,
            "can_answer":false,"is_authorization":true
        })
    );
    member.grant("PERMISSION_DECIDE", true).await;
    let granted = get(&path, StatusCode::OK).await;
    assert_eq!(granted["can_answer"], true);
    assert_eq!(granted["body_html"], "<p>Preview</p>");
    assert_eq!(granted["process_diagram"], json!({"nodes":[]}));
    assert_eq!(
        get("messages", StatusCode::OK).await["items"][0]["interaction"],
        granted
    );
    member.grant("CHAT_IMPERSONATE", true).await;
    assert_eq!(
        get(&format!("messages?agent_id={agent}"), StatusCode::OK).await["items"][0]["interaction"],
        restricted
    );
    sqlx::query("UPDATE messenger_interactions SET kind='mail_approval' WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(get(&path, StatusCode::OK).await, restricted);
    member.grant("MAIL_EDIT", true).await;
    assert_eq!(get(&path, StatusCode::OK).await, granted);
    member.grant("PERMISSION_DECIDE", false).await;
    assert_eq!(get(&path, StatusCode::OK).await, restricted);
    sqlx::query(
        "UPDATE messenger_interactions SET kind='ordinary_choice',user_id=NULL,
        expires_at=now()-interval '1 minute' WHERE id=$1",
    )
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    let expired = get(&path, StatusCode::OK).await;
    assert_eq!(expired["status"], "EXPIRED");
    assert_eq!(expired["can_answer"], false);
    assert_eq!(expired["is_authorization"], false);
    assert_eq!(expired["body_html"], "<p>Preview</p>");
    assert!(expired["process_diagram"].is_null());
    let stored: String =
        sqlx::query_scalar("SELECT status FROM messenger_interactions WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored, "PENDING");
    sqlx::query("UPDATE messenger_interactions SET status='RESOLVED',resolution=$2 WHERE id=$1")
        .bind(id)
        .bind(json!({"option_id":"ok","private":"capture"}))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE connections SET active=false WHERE id=(SELECT connection_id FROM messenger_rooms WHERE id=$1)")
        .bind(room).execute(&pool).await.unwrap();
    let resolved = get(&path, StatusCode::OK).await;
    assert_eq!(resolved["status"], "RESOLVED");
    assert_eq!(resolved["selected_option_id"], "ok");
    assert_eq!(resolved["can_answer"], false);
    assert!(!resolved.to_string().contains("capture"));
    sqlx::query("UPDATE messenger_interactions SET user_id='user:0' WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    get(&path, StatusCode::NOT_FOUND).await;
    sqlx::query("UPDATE messenger_interactions SET user_id=NULL,room_id=gen_random_uuid()::text WHERE id=$1")
        .bind(id).execute(&pool).await.unwrap();
    get(&path, StatusCode::NOT_FOUND).await;
    member.grant("AGENT_MANAGE_ALL", false).await;
    get(&path, StatusCode::FORBIDDEN).await;
    member.grant("AGENT_MANAGE_ALL", true).await;
    member.grant("CHAT_ACCESS", false).await;
    get(&path, StatusCode::FORBIDDEN).await;
    member.grant("CHAT_ACCESS", true).await;
    sqlx::query("UPDATE messenger_room_users SET role='member' WHERE room_id=$1")
        .bind(room)
        .execute(&pool)
        .await
        .unwrap();
    get(&format!("{path}?agent_id={agent}"), StatusCode::FORBIDDEN).await;
    server.abort();
    let _ = server.await;
}
