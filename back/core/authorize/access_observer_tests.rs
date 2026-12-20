use std::{error::Error, sync::Arc, time::Duration};

use axum::{Extension, http::StatusCode};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgListener};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{catalogue, routes};
use crate::core::{http::AppState, store, user::UserAccessObserver, websocket::Wakeup};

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

    let Wakeup::Observer(_, connected) = store::wakeup() else { unreachable!() };
    connected(&pool, true);
    let get = |path: &str| client.get(format!("{origin}/{path}")).bearer_auth(&token);
    let initial = catalogue::definitions(&pool).await.unwrap().unwrap();
    // The flat endpoint historically returned the unsorted catalogue. A
    // database that has initialized its lists need not scan in ID order.
    let direct = sqlx::query_as::<_, super::Privilege>(
        "SELECT id,code,display_name,privilege_list_id FROM public.privileges",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let flat = get("privileges")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Vec<super::Privilege>>()
        .await
        .unwrap();
    assert_eq!(
        flat.iter().map(|row| row.id).collect::<Vec<_>>(),
        direct.iter().map(|row| row.id).collect::<Vec<_>>()
    );
    assert_eq!(get("privilege-lists").send().await.unwrap().status(), StatusCode::OK);
    assert!(Arc::ptr_eq(&initial, &catalogue::definitions(&pool).await.unwrap().unwrap()));
    let list = post("privilege-lists", json!({"display_name":code})).send().await.unwrap();
    assert_eq!(list.status(), StatusCode::CREATED);
    let list = response_id(list).await;
    let empty = catalogue::definitions(&pool).await.unwrap().unwrap();
    assert!(!Arc::ptr_eq(&initial, &empty));
    let permission = post("privileges", json!({"code":code,"privilege_list_id":list})).send().await.unwrap();
    assert_eq!(permission.status(), StatusCode::CREATED);
    let permission = response_id(permission).await;
    let grouped = get("privilege-lists").send().await.unwrap().json::<Vec<Value>>().await.unwrap();
    for group in &grouped {
        let members = group["privileges"].as_array().unwrap();
        assert!(members.iter().is_sorted_by_key(|row| row["id"].as_i64().unwrap()));
    }
    let item = grouped.iter().find(|row| row["id"] == list).unwrap();
    assert_eq!(item["privileges"][0]["id"], permission);
    let warm = catalogue::definitions(&pool).await.unwrap().unwrap();
    assert!(!Arc::ptr_eq(&empty, &warm));
    let unchanged = client.put(format!("{origin}/privilege-lists/{list}"))
        .bearer_auth(&token).json(&json!({"display_name":code})).send().await.unwrap();
    assert_eq!(unchanged.status(), StatusCode::OK);
    assert!(Arc::ptr_eq(&warm, &catalogue::definitions(&pool).await.unwrap().unwrap()));
    let removed = client.delete(format!("{origin}/privilege-lists/{list}"))
        .bearer_auth(&token).send().await.unwrap();
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);
    let ungrouped = get("privileges").send().await.unwrap().json::<Vec<Value>>().await.unwrap();
    assert!(ungrouped.iter().any(|row| row["id"] == permission && row["privilege_list_id"].is_null()));
    let removed = client.delete(format!("{origin}/privileges/{permission}"))
        .bearer_auth(&token).send().await.unwrap();
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);
    let clean = catalogue::definitions(&pool).await.unwrap().unwrap();
    assert!(!clean.privileges.iter().any(|row| row.id == permission));

    let created_role = post("roles", json!({"code": code})).send().await.unwrap();
    assert_eq!(created_role.status(), StatusCode::CREATED);
    let role = response_id(created_role).await;
    let options = get("role-options").send().await.unwrap().json::<Vec<Value>>().await.unwrap();
    assert!(options.iter().any(|row| row["id"] == role));
    let editor = get("roles").send().await.unwrap().json::<Vec<Value>>().await.unwrap();
    let unassigned = editor.iter().find(|row| row["id"] == role).unwrap();
    assert_eq!(unassigned["privileges"], json!([]));
    let admin = editor.iter().find(|row| row["code"] == "admin").unwrap();
    assert!(admin["privileges"].as_array().unwrap().iter().any(|row| row["code"] == "READ_USER"));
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
    // A cached catalogue must never keep the rights that once opened it.
    sqlx::query("UPDATE public.assignments SET deleted_at=now() WHERE user_id=$1")
        .bind(user).execute(&pool).await.unwrap();
    for path in ["privileges", "privilege-lists", "role-options"] {
        assert_eq!(get(path).send().await.unwrap().status(), StatusCode::FORBIDDEN);
    }
    store::invalidate(&pool, &["privileges"]);
    assert!(!Arc::ptr_eq(&clean, &catalogue::definitions(&pool).await.unwrap().unwrap()));
    connected(&pool, false);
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
