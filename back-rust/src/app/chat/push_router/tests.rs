use std::sync::Arc;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use reqwest::{Client, Method};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    app::{
        chat::message_router::tests::{new_user, token},
        llm::rig::provider_transport,
    },
    core::params::{self, crypto::Encryption},
};

#[test]
fn endpoint_validation_keeps_the_opaque_identity_without_accepting_other_schemes() {
    let url = "https://PUSH.example.invalid:443/opaque%2Fname?token=A%2bb";
    assert_eq!(push_service::endpoint(&format!(" {url} \n")), Some(url));
    for rejected in [
        "https:abc",
        "https:///example.invalid",
        "https://",
        "https://user:pw@example.invalid/",
        "http://example.invalid/",
        "https://example.invalid/line\nbreak",
        "https://example.invalid/\\path",
    ] {
        assert!(push_service::endpoint(rejected).is_none(), "{rejected:?}");
    }
    assert_eq!(
        push_service::expiration(1_234.125)
            .unwrap()
            .timestamp_micros(),
        1_234_125
    );
    for rejected in [-0.1, f64::NAN, f64::INFINITY, 253_402_300_800_000.0] {
        assert!(push_service::expiration(rejected).is_none());
    }
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_push_routes_keep_the_shared_identity_and_manage_only_the_current_device() {
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let stamp = Uuid::new_v4().simple().to_string()[..12].to_owned();
    let (owner, owner_email) = new_user(&pool, &format!("push-owner-{stamp}")).await;
    let (other, other_email) = new_user(&pool, &format!("push-other-{stamp}")).await;
    let (outsider, outsider_email) = new_user(&pool, &format!("push-outsider-{stamp}")).await;
    let granted = role(&pool, &format!("push-granted-{stamp}"), true).await;
    let denied = role(&pool, &format!("push-denied-{stamp}"), false).await;
    sqlx::query(
        "INSERT INTO public.assignments (user_id,role_id,is_default)
        VALUES ($1,$4,true),($2,$4,true),($3,$5,true)",
    )
    .bind(owner)
    .bind(other)
    .bind(outsider)
    .bind(granted)
    .bind(denied)
    .execute(&pool)
    .await
    .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let owner_token = token(owner, &owner_email, granted, &key);
    let other_token = token(other, &other_email, granted, &key);
    let outsider_token = token(outsider, &outsider_email, denied, &key);
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: CancellationToken::new(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}/api/chat/push", listener.local_addr().unwrap());
    let worker = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap()
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let config = format!("{root}/configuration");
    let subscriptions = format!("{root}/subscriptions");
    let endpoint = format!("https://push.example.invalid/device/{stamp}?opaque=keep%2f");
    let payload = json!({"endpoint": format!(" {endpoint} "), "expiration_time": 1_800_000_000_123.125,
        "keys":{"p256dh":"synthetic-device-public-key","auth":"synthetic-device-secret"}});
    let disable = json!({"endpoint":endpoint});

    assert_eq!(
        request(&client, Method::GET, &config, None, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    for (method, url, data) in [
        (Method::GET, &config, None),
        (Method::POST, &subscriptions, Some(&payload)),
        (Method::DELETE, &subscriptions, Some(&disable)),
    ] {
        assert_eq!(
            request(&client, method, url, Some(&outsider_token), data)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
    }
    let (status, identity) = request(&client, Method::GET, &config, Some(&owner_token), None).await;
    assert_eq!(status, StatusCode::OK);
    let public = identity["public_key"].as_str().unwrap();
    let point = URL_SAFE_NO_PAD.decode(public).unwrap();
    assert_eq!(point.len(), 65);
    assert_eq!(point[0], 4);
    assert_eq!(identity, json!({"available":true, "public_key":public}));
    let stored_identity: String =
        sqlx::query_scalar("SELECT value FROM public.params WHERE name='WEB_PUSH_VAPID_KEYS'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(stored_identity.starts_with("gAAAA"));

    let mut invalid = payload.clone();
    invalid["keys"]["extra"] = json!(true);
    assert_eq!(
        request(
            &client,
            Method::POST,
            &subscriptions,
            Some(&owner_token),
            Some(&invalid)
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (first, retry) = tokio::join!(
        request(
            &client,
            Method::POST,
            &subscriptions,
            Some(&owner_token),
            Some(&payload)
        ),
        request(
            &client,
            Method::POST,
            &subscriptions,
            Some(&owner_token),
            Some(&payload)
        ),
    );
    assert_eq!(first.0, StatusCode::CREATED, "{:?}", first.1);
    assert_eq!(retry, first);
    let id: Uuid = serde_json::from_value(first.1["id"].clone()).unwrap();
    assert_eq!(first.1, json!({"id":id,"enabled":true}));
    let durable: (i32, String, String, String, String, DateTime<Utc>) = sqlx::query_as(
        "SELECT user_id,endpoint_hash,endpoint_encrypted,p256dh_encrypted,auth_encrypted,expiration_time
         FROM public.chat_push_subscriptions WHERE id=$1",
    ).bind(id).fetch_one(&pool).await.unwrap();
    assert_eq!(durable.0, owner);
    assert_eq!(
        durable.1,
        hex::encode(<sha2::Sha256 as sha2::Digest>::digest(endpoint.as_bytes()))
    );
    for (sealed, clear) in [
        (&durable.2, endpoint.as_str()),
        (&durable.3, "synthetic-device-public-key"),
        (&durable.4, "synthetic-device-secret"),
    ] {
        assert_ne!(sealed, clear);
        assert_eq!(encryption.decrypt(sealed).unwrap(), clear);
    }
    assert_eq!(durable.5.timestamp_micros(), 1_800_000_000_123_125);

    let ok = (StatusCode::OK, json!({"ok":true}));
    assert_eq!(
        request(
            &client,
            Method::DELETE,
            &subscriptions,
            Some(&other_token),
            Some(&disable)
        )
        .await,
        ok
    );
    assert!(subscription(&pool, id).await.1);
    assert_eq!(
        request(
            &client,
            Method::DELETE,
            &subscriptions,
            Some(&owner_token),
            Some(&disable)
        )
        .await,
        ok
    );
    assert!(!subscription(&pool, id).await.1);
    assert_eq!(
        request(
            &client,
            Method::DELETE,
            &subscriptions,
            Some(&owner_token),
            Some(&disable)
        )
        .await,
        ok
    );

    sqlx::query("UPDATE public.chat_push_subscriptions SET failure_count=8,last_failure_at=now() WHERE id=$1")
        .bind(id).execute(&pool).await.unwrap();
    // The original browser may opt in again after switching accounts. Its old
    // account loses the ability to disable the newly opted-in subscription.
    assert_eq!(
        request(
            &client,
            Method::POST,
            &subscriptions,
            Some(&other_token),
            Some(&payload)
        )
        .await,
        first
    );
    assert_eq!(
        request(
            &client,
            Method::DELETE,
            &subscriptions,
            Some(&owner_token),
            Some(&disable)
        )
        .await,
        ok
    );
    assert_eq!(subscription(&pool, id).await, (other, true, 0, None));
    assert_eq!(
        request(&client, Method::GET, &config, Some(&other_token), None)
            .await
            .1,
        identity
    );
    let unchanged: String =
        sqlx::query_scalar("SELECT value FROM public.params WHERE name='WEB_PUSH_VAPID_KEYS'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(unchanged, stored_identity);
    worker.abort();
}

async fn role(pool: &PgPool, code: &str, chat_access: bool) -> i32 {
    sqlx::query_scalar(
        "WITH role AS (INSERT INTO public.roles(code) VALUES($1) RETURNING id),
         grant_chat AS (INSERT INTO public.role_privileges (role_id,privilege_id)
           SELECT role.id,p.id FROM role CROSS JOIN public.privileges p WHERE $2 AND p.code='CHAT_ACCESS')
         SELECT id FROM role",
    ).bind(code).bind(chat_access).fetch_one(pool).await.unwrap()
}

async fn subscription(pool: &PgPool, id: Uuid) -> (i32, bool, i32, Option<DateTime<Utc>>) {
    sqlx::query_as("SELECT user_id,enabled,failure_count,last_failure_at FROM public.chat_push_subscriptions WHERE id=$1")
        .bind(id).fetch_one(pool).await.unwrap()
}

async fn request(
    client: &Client,
    method: Method,
    url: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let mut request = client.request(method, url);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    let json = response.json().await.unwrap();
    (status, json)
}
