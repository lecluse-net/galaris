use axum::http::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgPoolOptions;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{DOMAIN, FUNCTIONAL};
use crate::core::{authorize, http::AppState};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_role_created_by_api_keeps_explicit_grants_through_legacy_projections() {
    let pool = PgPoolOptions::new()
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let id = Uuid::new_v4().simple();
    let role_code = format!("authorize-{id}");
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("{role_code}@example.invalid"))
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

    let app = authorize::routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/authorize/roles",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap();
    let created = client
        .post(&url)
        .bearer_auth(&token)
        .header("Content-Type", "application/json")
        .body(json!({"code": role_code}).to_string())
        .send()
        .await
        .unwrap();
    let status = created.status();
    let body = created.text().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let role = serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_i64()
        .unwrap() as i32;
    let source_privilege: i32 =
        sqlx::query_scalar("SELECT id FROM public.privileges WHERE code='PARAMS_ACCESS'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let granted = client
        .post(format!("{url}/{role}/privileges"))
        .bearer_auth(&token)
        .header("Content-Type", "application/json")
        .body(json!({"privilege_ids": [source_privilege]}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(granted.status(), StatusCode::OK);

    // Both projections should still act on a role that predates the splits,
    // but neither should infer a grant on the role created through the API.
    let mut tx = pool.begin().await.unwrap();
    let legacy: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("legacy-{role_code}"))
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id) VALUES($1,$2)")
        .bind(legacy)
        .bind(source_privilege)
        .execute(&mut *tx)
        .await
        .unwrap();
    DOMAIN.apply(&mut tx).await.unwrap();
    FUNCTIONAL.apply(&mut tx).await.unwrap();
    let mut resulting_grants = Vec::new();
    for role in [legacy, role] {
        let grants = sqlx::query_scalar::<_, String>(
            "SELECT p.code FROM public.role_privileges rp
             JOIN public.privileges p ON p.id=rp.privilege_id WHERE rp.role_id=$1 ORDER BY p.code",
        )
        .bind(role)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        resulting_grants.push(grants);
    }
    tx.rollback().await.unwrap();
    sqlx::query("DELETE FROM public.roles WHERE id=$1")
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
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
    assert!(
        resulting_grants[0]
            .iter()
            .any(|code| code == "LLM_PROFILE_ACCESS")
    );
    assert!(
        resulting_grants[0]
            .iter()
            .any(|code| code == "LANGUAGE_CONFIG_ACCESS")
    );
    assert_eq!(resulting_grants[1], ["PARAMS_ACCESS"]);
}
