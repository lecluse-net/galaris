use std::{sync::Arc, time::Duration};

use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::core::params::{self, crypto::Encryption};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_sharing_preserves_live_access_and_rejects_stale_replacement() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let share = Uuid::new_v4();
    let code = format!("process-sharing-{share}");
    let (owner, editor, stranger) = (
        user(&pool, &format!("owner-{share}"), true).await,
        user(&pool, &format!("editor-{share}"), true).await,
        user(&pool, &format!("stranger-{share}"), false).await,
    );
    sqlx::query(
        "WITH config AS (
             INSERT INTO public.share_configs(id,resource_kind)
             VALUES($1,'process') RETURNING id
         ), service AS (
             INSERT INTO public.services(code,label,description,connection_schema)
             VALUES($2,'Synthetic','','{}') RETURNING id
         )
         INSERT INTO public.process_definitions(service_id,engine_process_id,label,code,
                                               bpmn_xml,owner_user_id,share_id,share_kind)
         SELECT service.id,$2,'Synthetic',$2,'<fixture/>',$3,config.id,'process' FROM service,config",
    ).bind(share).bind(&code).bind(owner.0).execute(&pool).await.unwrap();

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/processes/internal/definitions/{code}/sharing",
        listener.local_addr().unwrap()
    );
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: shutdown.clone(),
    };
    let stop = shutdown.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::process::routes().with_state(state))
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
    });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let owner_token = token(&owner, &key);
    let editor_token = token(&editor, &key);
    let stranger_token = token(&stranger, &key);
    let get = |token: &str| client.get(&url).bearer_auth(token).send();
    let put = |token: &str, version: i32, grants: Value| {
        client
            .put(&url)
            .bearer_auth(token)
            .json(&json!({
                "expected_lock_version": version, "level": "private", "grants": grants,
            }))
            .send()
    };
    let owner_state = get(&owner_token)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(owner_state["owner"]["id"], owner.0);
    assert_eq!(owner_state["lock_version"], 1);
    assert_eq!(owner_state["can_manage"], true);
    assert!(
        owner_state["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == editor.0 && entry["kind"] == "user")
    );
    assert_eq!(
        get(&editor_token).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&stranger_token).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    let grant = json!([{"kind": "user", "id": editor.0, "can_write": true}]);
    let duplicates = json!([grant[0].clone(), grant[0].clone()]);
    assert_eq!(
        put(&owner_token, 1, duplicates).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        put(&owner_token, 1, json!([{"kind": "user", "id": i32::MAX}]))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let (first, second) = tokio::join!(
        put(&owner_token, 1, grant.clone()),
        put(&owner_token, 1, grant.clone())
    );
    let (first, second) = (first.unwrap().status(), second.unwrap().status());
    assert!(matches!(
        (first, second),
        (StatusCode::OK, StatusCode::CONFLICT) | (StatusCode::CONFLICT, StatusCode::OK)
    ));
    let reader_state = get(&editor_token)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(reader_state["lock_version"], 2);
    assert_eq!(reader_state["can_manage"], false);
    assert_eq!(reader_state["options"], json!([]));
    assert_eq!(reader_state["grants"][0]["can_write"], true);
    assert_eq!(
        put(&editor_token, 2, json!([])).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let revoked = put(&owner_token, 2, json!([]))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(revoked["lock_version"], 3);
    assert_eq!(revoked["grants"], json!([]));
    assert_eq!(
        put(&owner_token, 2, grant).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        get(&editor_token).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let revision: i32 = sqlx::query_scalar("SELECT revision FROM public.share_configs WHERE id=$1")
        .bind(share)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(revision, 3);

    shutdown.cancel();
    server.await.unwrap().unwrap();
}

type User = (i32, i32, String);

async fn user(pool: &PgPool, name: &str, edit: bool) -> User {
    let email = format!("process-share-{name}@example.invalid");
    let (id, role): (i32, i32) = sqlx::query_as(
        "WITH usr AS (
             INSERT INTO public.users(email,hashed_password,is_active)
             VALUES($1,'synthetic',true) RETURNING id
         ), role AS (
             INSERT INTO public.roles(code) VALUES($2) RETURNING id
         ), assignment AS (
             INSERT INTO public.assignments(user_id,role_id,is_default)
             SELECT usr.id,role.id,true FROM usr,role
         ), grant_privilege AS (
             INSERT INTO public.role_privileges(role_id,privilege_id)
             SELECT role.id,p.id FROM role,public.privileges p WHERE $3 AND p.code='PROCESS_EDIT'
         )
         SELECT usr.id,role.id FROM usr,role",
    )
    .bind(&email)
    .bind(name)
    .bind(edit)
    .fetch_one(pool)
    .await
    .unwrap();
    (id, role, email)
}

fn token((id, role, email): &User, key: &str) -> String {
    encode(
        &Header::default(),
        &json!({
            "sub": email, "user_id": id, "role_id": role, "exp": Utc::now().timestamp()+120,
        }),
        &EncodingKey::from_secret(key.as_bytes()),
    )
    .unwrap()
}
