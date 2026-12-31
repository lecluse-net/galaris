use std::collections::BTreeMap;

use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Request, State},
    routing::post,
};
use sqlx::postgres::PgPoolOptions;
use tokio::{net::TcpListener, sync::mpsc};
use uuid::Uuid;

use super::*;

fn jwt(account: &str, expires: f64) -> String {
    let claims = json!({
        "https://api.openai.com/auth": {"chatgpt_account_id": account},
        "exp": expires,
    });
    format!("e30.{}.fixture", URL_SAFE_NO_PAD.encode(claims.to_string()))
}

#[test]
fn endpoints_and_legacy_access_tokens_follow_the_shared_contract() {
    assert!(is_pinned_endpoint("https://chatgpt.com/backend-api/codex/"));
    for endpoint in [
        "http://chatgpt.com/backend-api/codex",
        "https://chatgpt.com.example.invalid/backend-api/codex",
        "https://chatgpt.com/backend-api/codex?redirect=example.invalid",
        "https://fixture@chatgpt.com/backend-api/codex",
        "https://chatgpt.com/backend-api/codex/responses",
    ] {
        assert!(!is_pinned_endpoint(endpoint));
    }

    let credentials = json!({
        "access_token": jwt("synthetic-account", 1000.0),
        "expires_at": null,
        "account_id": "untrusted-stale-metadata",
    });
    assert!(credentials_are_fresh(&credentials, 879.0));
    assert!(credentials_are_fresh(&credentials, 999.5));
    assert!(!credentials_are_fresh(&credentials, 1000.0));
    let scope = CredentialScope {
        provider_id: 1,
        owner_id: Some(1),
    };
    let credential = session(&credentials, "encrypted-revision", scope).unwrap();
    assert!(credential.rejected_credential_binding().is_some());
    assert_eq!(
        credential.into_credentials().1.as_deref(),
        Some("synthetic-account")
    );
    let opaque = json!({"access_token": "opaque-test"});
    let key =
        Encryption::from_master_key(Some("synthetic-only shared Codex master key"), false).unwrap();
    let stored = key.encrypt(&credentials.to_string());
    let renewed = |account: &str| {
        json!({"access_token":jwt(account,2000.0),
        "account_id":"untrusted-stale-metadata"})
        .to_string()
    };
    assert!(same_account(&key, &stored, &renewed("synthetic-account")));
    assert!(!same_account(&key, &stored, &renewed("unrelated-account")));
    assert!(!same_account(&key, &stored, &opaque.to_string()));
    assert!(credentials_are_fresh(&opaque, 1000.0));
    assert!(
        session(&opaque, "encrypted-revision", scope)
            .unwrap()
            .rejected_credential_binding()
            .is_none()
    );
}

async fn connected_fixture(credentials: Value) -> (PgPool, Encryption, CredentialScope, String) {
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let key =
        Encryption::from_master_key(Some("synthetic-only shared Codex master key"), false).unwrap();
    let fixture = Uuid::new_v4().simple().to_string();
    let owner: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("codex-owner-{fixture}@example.invalid"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let encrypted = key.encrypt(&credentials.to_string());
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,user_id,
                                   subscription_acknowledged,oauth_credentials)
         VALUES($1,'openai-chatgpt','openai_chatgpt',$2,$3,true,$4) RETURNING id",
    )
    .bind(format!("Codex fixture {fixture}"))
    .bind(CODEX_BASE)
    .bind(owner)
    .bind(&encrypted)
    .fetch_one(&pool)
    .await
    .unwrap();
    (
        pool,
        key,
        CredentialScope {
            provider_id: provider,
            owner_id: Some(owner),
        },
        encrypted,
    )
}

async fn remove_fixture(pool: &PgPool, scope: CredentialScope) {
    sqlx::query("DELETE FROM llm_providers WHERE id=$1")
        .bind(scope.provider_id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM users WHERE id=$1")
        .bind(scope.owner_id)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_codex_refresh_serializes_credential_rotation() {
    let _fixture = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    let (pool, key, scope, old) = connected_fixture(json!({
        "access_token": "old-synthetic-access",
        "refresh_token": "old-synthetic-refresh",
        "expires_at": 1,
        "source": "device-code",
    }))
    .await;
    let CredentialScope {
        provider_id: provider,
        owner_id: owner,
    } = scope;
    type Issuer = (String, mpsc::UnboundedSender<()>);
    async fn rotate(State((token, seen)): State<Issuer>, request: Request) -> Json<Value> {
        assert_eq!(
            request.headers()[header::CONTENT_TYPE],
            "application/x-www-form-urlencoded"
        );
        assert!(request.headers().get(header::AUTHORIZATION).is_none());
        let body = to_bytes(request.into_body(), 4096).await.unwrap();
        let form: BTreeMap<_, _> = url::form_urlencoded::parse(&body).into_owned().collect();
        assert_eq!(form["grant_type"], "refresh_token");
        assert_eq!(form["refresh_token"], "old-synthetic-refresh");
        assert_eq!(form["client_id"], CLIENT_ID);
        seen.send(()).unwrap();
        Json(
            json!({"access_token": token, "refresh_token": "new-synthetic-refresh", "metadata":"a".repeat(65_537)}),
        )
    }
    let next = jwt("synthetic-account", now_seconds() + 3600.0);
    let (observed, mut requests) = mpsc::unbounded_channel();
    let server = Router::new()
        .route("/oauth/token", post(rotate))
        .route(
            "/oauth/limited",
            post(|| async { StatusCode::TOO_MANY_REQUESTS }),
        )
        .route(
            "/oauth/rejected",
            post(|| async { StatusCode::UNAUTHORIZED }),
        )
        .with_state((next.clone(), observed));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let issuer = format!("{host}/oauth/token");
    let server = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
    let transport = crate::app::inference::transport::provider_transport().unwrap();
    let client = transport.inner().unwrap();

    let prepared = load_with_issuer(&pool, client, &key, provider, owner, false, &issuer)
        .await
        .unwrap();
    let previous_revision = prepared.credential_revision();
    assert_eq!(prepared.into_credentials().0, "old-synthetic-access");
    assert!(requests.try_recv().is_err());
    let (first, second) = tokio::join!(
        load_with_issuer(&pool, client, &key, provider, owner, true, &issuer),
        load_with_issuer(&pool, client, &key, provider, owner, true, &issuer),
    );
    let first = first.unwrap();
    let second = second.unwrap();
    let revision = first.credential_revision();
    assert_ne!(revision, previous_revision);
    assert_eq!(second.credential_revision(), revision);
    for session in [first, second] {
        let tokens = session.into_credentials();
        assert_eq!(tokens.0, next);
        assert_eq!(tokens.1.as_deref(), Some("synthetic-account"));
    }
    assert!(requests.try_recv().is_ok());
    assert!(requests.try_recv().is_err());

    let mut transaction = pool.begin().await.unwrap();
    assert_eq!(
        current_credential_revision(&mut transaction, provider, owner.unwrap())
            .await
            .unwrap(),
        revision
    );
    transaction.commit().await.unwrap();
    let encrypted: String =
        sqlx::query_scalar("SELECT oauth_credentials FROM llm_providers WHERE id=$1")
            .bind(provider)
            .fetch_one(&pool)
            .await
            .unwrap();
    let rotated: Value = serde_json::from_str(&key.decrypt(&encrypted).unwrap()).unwrap();
    assert_eq!(rotated["refresh_token"], "new-synthetic-refresh");
    assert!(matches!(
        load_with_issuer(
            &pool,
            client,
            &key,
            provider,
            Some(owner.unwrap() + 1),
            true,
            &issuer
        )
        .await,
        Err(InferenceError::Forbidden)
    ));
    assert!(requests.try_recv().is_err());

    sqlx::query("UPDATE llm_providers SET oauth_credentials=$2 WHERE id=$1")
        .bind(provider)
        .bind(&old)
        .execute(&pool)
        .await
        .unwrap();
    for (path, still_connected) in [("limited", true), ("rejected", false)] {
        let issuer = format!("{host}/oauth/{path}");
        assert!(matches!(
            load_with_issuer(&pool, client, &key, provider, owner, true, &issuer).await,
            Err(InferenceError::Unavailable(_))
        ));
        let stored: Option<String> =
            sqlx::query_scalar("SELECT oauth_credentials FROM llm_providers WHERE id=$1")
                .bind(provider)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(stored.as_deref(), still_connected.then_some(old.as_str()));
    }

    sqlx::query("UPDATE llm_providers SET user_id=NULL, chatgpt_configured=true, oauth_credentials=$2 WHERE id=$1")
        .bind(provider).bind(&old).execute(&pool).await.unwrap();
    assert!(matches!(
        load_session(&pool, client, &key, provider, owner.unwrap(), false).await,
        Err(InferenceError::Forbidden)
    ));
    let staged = load_with_issuer(&pool, client, &key, provider, None, true, &issuer)
        .await
        .unwrap();
    assert_eq!(staged.into_credentials().0, next);
    assert!(requests.try_recv().is_ok());
    sqlx::query("UPDATE llm_providers SET user_id=$2 WHERE id=$1")
        .bind(provider)
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        load_with_issuer(&pool, client, &key, provider, None, true, &issuer).await,
        Err(InferenceError::Forbidden)
    ));
    server.abort();
    remove_fixture(&pool, scope).await;
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_codex_forced_refresh_reuses_only_a_new_bearer_for_the_same_account() {
    let _fixture = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    let old = jwt("synthetic-original", now_seconds() + 1800.0);
    let next = jwt("synthetic-original", now_seconds() + 3600.0);
    let foreign = jwt("synthetic-reconnected", now_seconds() + 3600.0);
    let credentials =
        |token: &str| json!({"access_token": token, "refresh_token": "synthetic-refresh"});
    let (pool, key, scope, seal) = connected_fixture(credentials(&old)).await;
    let refused = session(&credentials(&old), &seal, scope)
        .unwrap()
        .rejected_credential_binding()
        .unwrap();
    let (observed, mut requests) = mpsc::unbounded_channel();
    type Issuer = (String, String, mpsc::UnboundedSender<()>);
    async fn rotate(State((token, foreign, seen)): State<Issuer>, request: Request) -> Json<Value> {
        let connected = request.uri().path() == "/oauth/token";
        let body = to_bytes(request.into_body(), 4096).await.unwrap();
        let form: BTreeMap<_, _> = url::form_urlencoded::parse(&body).into_owned().collect();
        assert_eq!(form["refresh_token"], "synthetic-refresh");
        seen.send(()).unwrap();
        Json(json!({"access_token": if connected { token } else { foreign }}))
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let issuer = format!("{host}/oauth/token");
    let router = Router::new()
        .route("/oauth/token", post(rotate))
        .route("/oauth/foreign", post(rotate))
        .with_state((next.clone(), foreign.clone(), observed));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let transport = crate::app::inference::transport::provider_transport().unwrap();
    let client = transport.inner().unwrap();

    // Both calls used a still-fresh rejected bearer. The first rotates it,
    // then the second uses the current one without another request to the issuer.
    let (first, second) = tokio::join!(
        refresh_rejected_with_issuer(&pool, client, &key, refused, &issuer),
        refresh_rejected_with_issuer(&pool, client, &key, refused, &issuer),
    );
    let first = first.unwrap();
    let second = second.unwrap();
    assert_eq!(first.credential_revision(), second.credential_revision());
    assert_ne!(first.credential_revision(), fingerprint(&seal));
    assert_eq!(first.into_credentials().0, next);
    assert_eq!(second.into_credentials().0, next);
    assert!(requests.try_recv().is_ok());
    assert!(requests.try_recv().is_err());

    // A re-sealed copy of the rejected bearer, and a user reconnect to
    // another account, are neither a valid bearer to reuse nor a refresh grant.
    for (replacement, same_account, expected_error) in [
        (
            key.encrypt(&credentials(&old).to_string()),
            true,
            InferenceError::Unavailable("ChatGPT credentials changed after the request"),
        ),
        (
            key.encrypt(&credentials(&foreign).to_string()),
            false,
            InferenceError::Forbidden,
        ),
    ] {
        codex_accounts::write_credentials(
            &mut *pool.acquire().await.unwrap(),
            scope.provider_id,
            Some(&replacement),
        )
        .await
        .unwrap();
        assert_eq!(
            refresh_rejected_with_issuer(&pool, client, &key, refused, &issuer)
                .await
                .err(),
            Some(expected_error),
            "same_account={same_account}"
        );
        assert!(requests.try_recv().is_err());
    }

    // A faulty issuer return cannot silently move a still-current binding to
    // another account either. Keep the existing ciphertext intact.
    codex_accounts::write_credentials(
        &mut *pool.acquire().await.unwrap(),
        scope.provider_id,
        Some(&seal),
    )
    .await
    .unwrap();
    let wrong_issuer = format!("{host}/oauth/foreign");
    assert_eq!(
        refresh_rejected_with_issuer(&pool, client, &key, refused, &wrong_issuer)
            .await
            .err(),
        Some(InferenceError::Forbidden)
    );
    assert!(requests.try_recv().is_ok());
    let retained = current_credential_revision(
        &mut *pool.acquire().await.unwrap(),
        scope.provider_id,
        scope.owner_id.unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(retained, fingerprint(&seal));

    server.abort();
    remove_fixture(&pool, scope).await;
}
