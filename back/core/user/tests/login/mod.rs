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
    let app = routes().with_state(state).into_make_service_with_connect_info::<SocketAddr>();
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
