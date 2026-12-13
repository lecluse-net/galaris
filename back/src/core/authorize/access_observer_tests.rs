use std::{error::Error, time::Duration};

use axum::{Extension, http::StatusCode};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgListener};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::routes;
use crate::core::{http::AppState, user::UserAccessObserver};

const CHANNEL: &str = "test_role_access_observer";
const FAILURE: &str = "synthetic private observer diagnostic";

fn observe_committed_access(
    pool: PgPool,
    user_id: Option<i32>,
) -> BoxFuture<'static, Result<(), Box<dyn Error + Send + Sync>>> {
    Box::pin(async move {
        // A separate pool connection can only observe committed assignments.
        let payload = if let Some(user_id) = user_id {
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM public.assignments WHERE user_id=$1 AND deleted_at IS NULL",
            )
            .bind(user_id)
            .fetch_one(&pool)
            .await?;
            format!("{user_id}:{count}")
        } else {
            "all".to_owned()
        };
        sqlx::query("SELECT pg_notify($1,$2)")
            .bind(CHANNEL)
            .bind(payload)
            .execute(&pool)
            .await?;
        Err(std::io::Error::other(FAILURE).into())
    })
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_role_access_hook_observes_committed_changes_without_reversing_them() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPool::connect(&url).await.unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let code = format!("authorize-observer-{}", Uuid::new_v4().simple());
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("{code}@example.invalid"))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.assignments (user_id,role_id,is_default)
         SELECT $1,id,true FROM public.roles WHERE code='admin'",
    )
    .bind(user)
    .execute(&pool)
    .await
    .unwrap();
    let token = format!("ut_{}", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO public.user_tokens (user_id,token_encrypted,token_hash,enabled)
         VALUES($1,'synthetic',$2,true)",
    )
    .bind(user)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(&pool)
    .await
    .unwrap();

    let app = routes()
        .layer(Extension(UserAccessObserver(observe_committed_access)))
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: None,
            shutdown: CancellationToken::new(),
        });
    let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}/api/authorize", http.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(http, app).await.unwrap() });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let post = |path, data: Value| {
        client
            .post(format!("{origin}/{path}"))
            .bearer_auth(&token)
            .header("Content-Type", "application/json")
            .body(data.to_string())
    };
    let mut listener = PgListener::connect(&url).await.unwrap();
    listener.listen(CHANNEL).await.unwrap();

    let created_role = post("roles", json!({"code": code})).send().await.unwrap();
    assert_eq!(created_role.status(), StatusCode::CREATED);
    let role = response_id(created_role).await;
    let data = json!({"user_id": user, "role_id": role});
    let created = post("assignments", data.clone()).send().await.unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let assignment = response_id(created).await;
    assert_eq!(event(&mut listener).await, format!("{user}:2"));

    let duplicate = post("assignments", data).send().await.unwrap();
    assert_eq!(duplicate.status(), StatusCode::BAD_REQUEST);
    assert!(!duplicate.text().await.unwrap().contains(FAILURE));
    let removed = client
        .delete(format!("{origin}/assignments/{assignment}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);
    // The failed duplicate must not have notified an observer before the removal.
    assert_eq!(event(&mut listener).await, format!("{user}:1"));

    let removed = client
        .delete(format!("{origin}/roles/{role}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);
    assert_eq!(event(&mut listener).await, "all");
    sqlx::query("DELETE FROM public.user_tokens WHERE user_id=$1")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.users WHERE id=$1")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    server.abort();
}

async fn response_id(response: reqwest::Response) -> i32 {
    let body = response.text().await.unwrap();
    assert!(!body.contains(FAILURE));
    let id = serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_i64()
        .unwrap();
    i32::try_from(id).unwrap()
}

async fn event(listener: &mut PgListener) -> String {
    tokio::time::timeout(Duration::from_secs(5), listener.recv())
        .await
        .unwrap()
        .unwrap()
        .payload()
        .to_owned()
}
