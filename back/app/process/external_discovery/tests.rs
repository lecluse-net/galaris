use std::{
    sync::{Arc, atomic::{AtomicUsize, Ordering}},
    time::Duration,
};

use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::core::params::{self, crypto::Encryption};

use super::*;

static DISCOVERY_CALLS: AtomicUsize = AtomicUsize::new(0);

fn provider<'a>(
    _state: &'a AppState,
    app_host: &'a str,
) -> BoxFuture<'a, Result<Vec<Definition>, DiscoveryError>> {
    Box::pin(async move {
        assert_eq!(app_host, "galaris.example.invalid");
        DISCOVERY_CALLS.fetch_add(1, Ordering::SeqCst);
        Ok(vec![Definition {
            engine_process_id: "synthetic-remote-9".into(),
            label: "Synthetic report".into(),
            description: None,
            active: false,
        }])
    })
}

fn rejected<'a>(
    _state: &'a AppState,
    _app_host: &'a str,
) -> BoxFuture<'a, Result<Vec<Definition>, DiscoveryError>> {
    Box::pin(async { Err(DiscoveryError { code: "unauthorized" }) })
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_discovery_requires_both_privileges_in_the_active_role() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let marker = Uuid::new_v4();
    let email = format!("process-discovery-{marker}@example.invalid");
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(&email)
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut roles = Vec::new();
    for (name, privileges) in [
        ("process", &["PROCESS_ADMIN"][..]),
        ("global", &["AGENT_MANAGE_ALL"][..]),
        ("both", &["PROCESS_ADMIN", "AGENT_MANAGE_ALL"][..]),
    ] {
        let role: i32 = sqlx::query_scalar(
            "WITH test_role AS (
                INSERT INTO public.roles(code) VALUES($1) RETURNING id
            ), privileges AS (
                INSERT INTO public.role_privileges (role_id,privilege_id)
                SELECT test_role.id,p.id FROM test_role JOIN public.privileges p ON p.code=ANY($2)
            ), assignment AS (
                INSERT INTO public.assignments (user_id,role_id,is_default)
                SELECT $3,id,false FROM test_role
            )
            SELECT id FROM test_role",
        )
        .bind(format!("discovery-{name}-{marker}"))
        .bind(privileges)
        .bind(user)
        .fetch_one(&pool)
        .await
        .unwrap();
        roles.push(role);
    }

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let token = |role| {
        encode(
            &Header::default(),
            &json!({"sub":email,"user_id":user,"role_id":role,"exp":Utc::now().timestamp()+120}),
            &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
        )
        .unwrap()
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api", listener.local_addr().unwrap());
    let stop = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        secure_cookies: false,
        shutdown: stop.clone(),
    };
    let app = routes(
        vec![
            DefinitionDiscovery { service_code: "n8n", discover: provider },
            DefinitionDiscovery { service_code: "rejected-fixture", discover: rejected },
        ],
        "galaris.example.invalid".into(),
    )
    .with_state(state);
    let shutdown = stop.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
    });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let post = |path: &str, role| {
        client
            .post(format!("{base}/{path}"))
            .bearer_auth(token(role))
            .send()
    };
    let sync = "processes/definitions/sync";
    let before_calls = DISCOVERY_CALLS.load(Ordering::SeqCst);
    for role in &roles[..2] {
        assert_eq!(post(sync, *role).await.unwrap().status(), StatusCode::FORBIDDEN);
    }
    let unknown = format!("{sync}?service_code=unknown-fixture");
    assert_eq!(post(&unknown, roles[2]).await.unwrap().status(), StatusCode::BAD_GATEWAY);
    assert_eq!(DISCOVERY_CALLS.load(Ordering::SeqCst), before_calls);

    let before_rows = workflow_counts(&pool).await;
    for path in [
        sync,
        "processes/definitions/sync?service_code=n8n",
        "processes/definitions/sync?service_code=",
    ] {
        let response = post(path, roles[2]).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.json::<Value>().await.unwrap(),
            json!([{"engine_process_id":"synthetic-remote-9","label":"Synthetic report",
                    "description":null,"active":false}]),
        );
    }
    let response = post(&format!("{sync}?service_code=rejected-fixture"), roles[2]).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({"detail":"The process engine rejected the configured credentials."}),
    );
    assert_eq!(workflow_counts(&pool).await, before_rows);
    assert_eq!(DISCOVERY_CALLS.load(Ordering::SeqCst), before_calls + 3);

    stop.cancel();
    server.await.unwrap().unwrap();
}

async fn workflow_counts(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.process_definitions),
                (SELECT count(*) FROM public.process_runs),
                (SELECT count(*) FROM public.process_start_jobs)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}
