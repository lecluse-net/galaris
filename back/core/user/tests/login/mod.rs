use super::*;

#[tokio::test]
async fn oversized_login_payloads_are_rejected_before_credentials_are_checked() {
    crate::core::tls::install_default();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://test:test@127.0.0.1/synthetic").unwrap();
    pool.close().await;
    let state = AppState {
        pool, encryption: None, secure_cookies: false,
        shutdown: tokio_util::sync::CancellationToken::new(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = routes().layer(Extension(sessions::SessionClaims(|_, _, _| Box::pin(async { Ok(None) })))).with_state(state).into_make_service_with_connect_info::<SocketAddr>();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let password = "x".repeat(16 * 1024);
    for (route, content_type, body) in [
        ("login-json", "application/json",
            json!({"email":"example@example.org","password":password}).to_string()),
        ("login", "application/x-www-form-urlencoded",
            format!("username=example%40example.org&password={password}")),
    ] {
        let result = client.post(format!("http://{address}/api/auth/{route}"))
            .header(header::CONTENT_TYPE, content_type)
            .body(body).send().await.unwrap();
        assert_eq!(result.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(result.text().await.unwrap().contains("Invalid login credentials format"));
    }
    server.abort();
}

#[test]
fn accepts_complete_account_identifiers_and_separates_display_names() {
    let address = format!("{}@example.org", "x".repeat(256));
    assert_eq!(
        normalized_email(&format!("Example <{address}>")),
        Some(address)
    );
    assert!(normalized_email("Example\r\n<user@example.org>").is_none());
}

#[test]
fn limits_bursts_without_persistently_locking_other_clients() {
    let limit = LoginLimit::default();
    let ip = IpAddr::from([192, 0, 2, 1]);
    let now = Instant::now();
    for _ in 0..10 {
        assert!(limit.admit(ip, now).unwrap().is_none());
    }
    assert_eq!(limit.admit(ip, now).unwrap(), Some(60));
    assert!(
        limit
            .admit(IpAddr::from([192, 0, 2, 2]), now)
            .unwrap()
            .is_none()
    );
    assert!(
        limit
            .admit(ip, now + crate::core::http::rate_limit::WINDOW)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        (
            retry_seconds(4),
            retry_seconds(5),
            retry_seconds(6),
            retry_seconds(50)
        ),
        (None, Some(30), Some(60), Some(3600))
    );
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_identity_only_login_and_profile() -> Result<(), Box<dyn std::error::Error>> {
    use crate::core::{crypto::Encryption, user::{self, accounts::ProfileGuard}};
    use serde_json::Value;

    let pool = sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")?;
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(Arc::new(Encryption::from_master_key(Some(&master), false)?)),
        secure_cookies: false,
        shutdown: tokio_util::sync::CancellationToken::new(),
    };
    let email = format!("profile-{}@example.invalid", uuid::Uuid::new_v4());
    let plain = "IdentityOnly!Synthetic42";
    let hash = password::hash(plain.into()).await.unwrap();
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO users(email, hashed_password, is_active, created_at) VALUES($1,$2,true,now()) RETURNING id",
    ).bind(&email).bind(hash).fetch_one(&pool).await?;
    let hooks = user::AccountHooks {
        project_access: |_, _, _| panic!("editing a display name must not change access"),
        notify_initial_teams: |_| panic!("no team assigned"),
        settings: &[],
    };
    let guard = ProfileGuard(|_, _, _| panic!("no deactivation requested"));
    let app = user::routes(sessions::SessionClaims(|_, _, _| Box::pin(async { Ok(None) })))
        .merge(user::accounts::profile_routes(guard, hooks))
        .with_state(state)
        .into_make_service_with_connect_info::<SocketAddr>();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/api/auth", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let me = format!("{base}/me");
    assert_eq!(client.get(&me).send().await?.status(), StatusCode::UNAUTHORIZED);
    let login = client.post(format!("{base}/login-json"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(json!({"email":email, "password":plain}).to_string())
        .send().await?.error_for_status()?;
    let response: Value = serde_json::from_slice(&login.bytes().await?)?;
    let token = response["access_token"].as_str().unwrap();
    client.put(&me).bearer_auth(token)
        .header(header::CONTENT_TYPE, "application/json")
        .body(json!({"display_name":"Personal profile"}).to_string())
        .send().await?.error_for_status()?;
    let profile = client.get(&me).bearer_auth(token).send().await?.error_for_status()?;
    let profile: Value = serde_json::from_slice(&profile.bytes().await?)?;
    assert_eq!(profile["id"], id);
    assert_eq!(profile["display_name"], "Personal profile");
    assert_eq!(client.get(format!("{base}/users")).bearer_auth(token).send().await?.status(), StatusCode::NOT_FOUND);
    server.abort();
    sqlx::query("DELETE FROM users WHERE id=$1").bind(id).execute(&pool).await?;
    Ok(())
}
