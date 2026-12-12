use std::sync::Arc;

use axum::http::StatusCode;
use chrono::Duration;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::super::{
    message_router::tests::token,
    push_delivery::tests::{Fixture, test_pool},
};
use super::*;
use crate::app::messenger::native_history::questions::enabled_channels;
use crate::core::params::{self, crypto::Encryption};

#[test]
fn inbox_channel_filter_ignores_retired_bridges_and_keeps_tool_availability() {
    let active = enabled_channels(Some(r#"["nextcloud_talk","retired",false]"#));
    assert!(active.iter().any(|kind| kind == "nextcloud_talk"));
    assert!(active.iter().any(|kind| kind == "mail"));
    assert!(!active.iter().any(|kind| kind == "internal" || kind == "retired"));
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_inbox_http_counts_durable_unread_and_only_authorized_active_questions() {
    let pool = test_pool().await;
    let fixture = Fixture::new(&pool).await;
    let mut producer = pool.begin().await.unwrap();
    let message = fixture.append(&mut producer, fixture.sender, true).await;
    producer.commit().await.unwrap();
    let start = DateTime::<Utc>::from_timestamp(Utc::now().timestamp(), 0).unwrap();
    let soon = start + Duration::minutes(20);
    let early = start + Duration::minutes(10);
    let most_urgent = start + Duration::minutes(5);
    let other = format!("user:{}", fixture.viewer + 100_000);
    for (kind, expiry, recipient, published) in [
        ("process_human_activity", None, None, true),
        ("remembered_permission", Some(soon), None, true),
        ("tool_action_authorization", Some(early), None, true),
        ("mail_approval", Some(most_urgent), None, true),
        (
            "process_human_activity",
            Some(start - Duration::minutes(1)),
            None,
            true,
        ),
        (
            "process_human_activity",
            Some(most_urgent),
            Some(other.as_str()),
            true,
        ),
        ("process_human_activity", Some(most_urgent), None, false),
    ] {
        sqlx::query("INSERT INTO public.messenger_interactions
            (id,reference,kind,agent_id,connection_id,service_id,room_id,user_id,title,options,metadata,prompt_message_id,expires_at)
            SELECT $2,$3,$4,c.agent_id,c.id,c.service_id,r.id::text,$5,'Synthetic question','[]','{}',$6,$7
            FROM public.messenger_rooms r JOIN public.connections c ON c.id=r.connection_id WHERE r.id=$1")
            .bind(fixture.room).bind(Uuid::new_v4()).bind(&Uuid::new_v4().simple().to_string()[..12])
            .bind(kind).bind(recipient).bind(published.then(||message.to_string())).bind(expiry)
            .execute(&pool).await.unwrap();
    }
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
    let endpoint = format!("http://{}/api/chat/inbox", listener.local_addr().unwrap());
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
    assert_eq!(
        http.get(&endpoint).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let summary = || async {
        let response = http
            .get(&endpoint)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        response.json::<Value>().await.unwrap()
    };
    assert_eq!(
        summary().await,
        json!({"unread_count":1,"pending_question_count":1,"pending_question_next_expiry":null})
    );
    fixture.grant("PERMISSION_DECIDE", true).await;
    assert_eq!(
        summary().await,
        json!({"unread_count":1,"pending_question_count":3,"pending_question_next_expiry":early})
    );
    fixture.grant("MAIL_EDIT", true).await;
    assert_eq!(
        summary().await,
        json!({"unread_count":1,"pending_question_count":4,"pending_question_next_expiry":most_urgent})
    );
    fixture.grant("PERMISSION_DECIDE", false).await;
    assert_eq!(
        summary().await,
        json!({"unread_count":1,"pending_question_count":1,"pending_question_next_expiry":null})
    );
    // Losing the channel hides the question, but its delivered message is unread.
    sqlx::query(
        "UPDATE public.connections SET active=false
         WHERE id=(SELECT connection_id FROM public.messenger_rooms WHERE id=$1)",
    )
    .bind(fixture.room)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        summary().await,
        json!({"unread_count":1,"pending_question_count":0,"pending_question_next_expiry":null})
    );
    sqlx::query(
        "UPDATE public.connections SET active=true
         WHERE id=(SELECT connection_id FROM public.messenger_rooms WHERE id=$1)",
    )
    .bind(fixture.room)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE public.messenger_room_users m SET read_through_position=prompt.journal_position
         FROM public.messenger_messages prompt JOIN public.messenger_users i ON i.galaris_user_id=$2
         WHERE prompt.id=$1 AND m.room_id=prompt.messenger_room_id AND m.user_id=i.id",
    )
    .bind(message)
    .bind(fixture.viewer)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        summary().await,
        json!({"unread_count":0,"pending_question_count":1,"pending_question_next_expiry":null})
    );
    let mut producer = pool.begin().await.unwrap();
    fixture.append(&mut producer, fixture.sender, true).await;
    producer.commit().await.unwrap();
    assert_eq!(summary().await["unread_count"], 1);
    sqlx::query(
        "UPDATE public.messenger_room_users m SET archived=true FROM public.messenger_users i
         WHERE m.user_id=i.id AND i.galaris_user_id=$2 AND m.room_id=$1",
    )
    .bind(fixture.room)
    .bind(fixture.viewer)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        summary().await,
        json!({"unread_count":0,"pending_question_count":0,"pending_question_next_expiry":null})
    );
    fixture.grant("CHAT_ACCESS", false).await;
    assert_eq!(
        http.get(&endpoint)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    server.abort();
}
