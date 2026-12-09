use std::sync::Arc;

use reqwest::{Client, Method};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    app::chat::{
        history_router,
        message_router::tests::{new_user, token},
        push_delivery::{
            self, Outcome,
            tests::{Fixture, test_pool},
        },
    },
    core::params::{self, crypto::Encryption},
};

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_room_preferences_are_personal_durable_and_fence_push() {
    let pool = test_pool().await;
    let fixture = Fixture::new(&pool).await;
    let stamp = Uuid::new_v4().simple().to_string();
    let (peer, peer_email) = new_user(&pool, &format!("room-pref-peer-{stamp}")).await;
    let (stranger, stranger_email) = new_user(&pool, &format!("room-pref-stranger-{stamp}")).await;
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES ($1,$3,true),($2,$3,true)")
        .bind(peer).bind(stranger).bind(fixture.role).execute(&pool).await.unwrap();
    let peer_identity = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.messenger_users(id,service_id,external_id,galaris_user_id)
        SELECT $2,c.service_id,'user:' || $3::integer::text,$3 FROM public.messenger_rooms r
        JOIN public.connections c ON c.id=r.connection_id WHERE r.id=$1",
    )
    .bind(fixture.room)
    .bind(peer_identity)
    .bind(peer)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.messenger_room_users(room_id,user_id) VALUES($1,$2)")
        .bind(fixture.room)
        .bind(peer_identity)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE public.messenger_rooms SET kind='group' WHERE id=$1")
        .bind(fixture.room)
        .execute(&pool)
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
    let viewer = token(fixture.viewer, &email, fixture.role, &key);
    let peer_token = token(peer, &peer_email, fixture.role, &key);
    let stranger = token(stranger, &stranger_email, fixture.role, &key);
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let room = format!(
        "http://{}/api/chat/rooms/{}",
        socket.local_addr().unwrap(),
        fixture.room
    );
    let mute = format!("{room}/mute");
    let archive = format!("{room}/archive");
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    };
    let server = tokio::spawn(async move {
        axum::serve(socket, history_router::routes().with_state(state))
            .await
            .unwrap()
    });
    let http = crate::app::llm::provider_resources::client().unwrap();
    let preferences = json!({"label":"  Échanges synthétiques  ","show_last_message":false});
    assert_eq!(
        request(&http, Method::PATCH, &room, &stranger, Some(&preferences))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request(
            &http,
            Method::POST,
            &mute,
            &stranger,
            Some(&json!({"muted":true}))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let invalid = json!({"label":" ","show_last_message":true});
    assert_eq!(
        request(&http, Method::PATCH, &room, &viewer, Some(&invalid))
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (status, local) = request(&http, Method::PATCH, &room, &viewer, Some(&preferences)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(local["id"], json!(fixture.room));
    assert_eq!(local["label"], "Échanges synthétiques");
    assert_eq!(local["show_last_message"], false);
    let reopened = request(&http, Method::GET, &room, &viewer, None).await.1;
    assert_eq!(reopened["label"], local["label"]);
    let other = request(&http, Method::GET, &room, &peer_token, None)
        .await
        .1;
    assert_eq!(other["label"], "Synthetic Push room");
    assert_eq!(other["show_last_message"], true);

    let enqueued = fixture.next().await;
    assert_eq!(
        request(
            &http,
            Method::POST,
            &mute,
            &viewer,
            Some(&json!({"muted":true}))
        )
        .await,
        (StatusCode::OK, json!({"ok":true}))
    );
    let mut dispatch = pool.begin().await.unwrap();
    assert!(
        push_delivery::prepare(&mut dispatch, &enqueued)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        push_delivery::finish(&mut dispatch, &enqueued, Outcome::Cancelled)
            .await
            .unwrap()
    );
    dispatch.commit().await.unwrap();
    assert_eq!(
        request(&http, Method::GET, &room, &viewer, None).await.1["muted"],
        true
    );
    assert_eq!(
        request(&http, Method::GET, &room, &peer_token, None)
            .await
            .1["muted"],
        false
    );

    assert_eq!(
        request(
            &http,
            Method::POST,
            &mute,
            &viewer,
            Some(&json!({"muted":false}))
        )
        .await
        .0,
        StatusCode::OK
    );
    let next = fixture.next().await;
    let mut dispatch = pool.begin().await.unwrap();
    let authorized = push_delivery::prepare(&mut dispatch, &next)
        .await
        .unwrap()
        .unwrap();
    assert!(!authorized.show_preview);
    assert!(
        push_delivery::finish(&mut dispatch, &next, Outcome::Cancelled)
            .await
            .unwrap()
    );
    dispatch.commit().await.unwrap();

    let (_, archived) = request(
        &http,
        Method::PATCH,
        &archive,
        &viewer,
        Some(&json!({"archived":true})),
    )
    .await;
    assert_eq!(archived["archived"], true);
    assert_eq!(archived["unread_count"], 0);
    assert_eq!(
        request(&http, Method::GET, &room, &peer_token, None)
            .await
            .1["archived"],
        false
    );
    let (_, restored) = request(
        &http,
        Method::PATCH,
        &archive,
        &viewer,
        Some(&json!({"archived":false})),
    )
    .await;
    assert_eq!(restored["archived"], false);
    assert_eq!(restored["unread_count"], 2);
    fixture.grant("CHAT_ACCESS", false).await;
    assert_eq!(
        request(
            &http,
            Method::POST,
            &mute,
            &viewer,
            Some(&json!({"muted":true}))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    fixture.grant("CHAT_ACCESS", true).await;
    assert_eq!(
        request(&http, Method::GET, &room, &viewer, None).await.1["muted"],
        false
    );
    server.abort();
}

async fn request(
    http: &Client,
    method: Method,
    url: &str,
    token: &str,
    data: Option<&Value>,
) -> (StatusCode, Value) {
    let mut request = http
        .request(method, url)
        .bearer_auth(token)
        .timeout(std::time::Duration::from_secs(5));
    if let Some(data) = data {
        request = request.json(data);
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    (status, response.json().await.unwrap())
}
