use super::*;

#[test]
fn software_distinguishes_unreachable_missing_and_legacy_helpers() {
    let remote = Some("example.invalid");
    let embedded = Some("ssh-executor");
    assert_eq!(helper_status(remote, Err(sftp::ReadError::Timeout)), "unknown");
    assert_eq!(helper_status(remote, Ok(None)), "missing");
    assert_eq!(helper_status(remote, Ok(Some("2".into()))), "outdated");
    assert_eq!(helper_status(embedded, Ok(Some("2".into()))), "current");
    assert_eq!(helper_status(remote, Ok(Some("3".into()))), "current");
}

#[tokio::test]
async fn console_requires_login_before_executor_access_ssh_or_configuration_changes() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/console", listener.local_addr().unwrap());
    let router = routes().with_state(AppState {
        pool: sqlx::postgres::PgPoolOptions::new()
            .connect_lazy_with(sqlx::postgres::PgConnectOptions::new()),
        encryption: None,
        secure_cookies: false,
        shutdown: tokio_util::sync::CancellationToken::new(),
    });
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build().unwrap();
    use reqwest::Method;
    for (method, path, expected) in [
        (Method::GET, "executor/status", StatusCode::UNAUTHORIZED),
        (Method::GET, "executor/availability", StatusCode::UNAUTHORIZED),
        (Method::POST, "executor/action", StatusCode::UNAUTHORIZED),
        (Method::POST, "host-key/scan", StatusCode::UNAUTHORIZED),
        (Method::GET, "connections/7/software", StatusCode::UNAUTHORIZED),
        (Method::POST, "connections/7/test", StatusCode::UNAUTHORIZED),
        (Method::POST, "connections/7/generate-key", StatusCode::UNAUTHORIZED),
        (Method::POST, "connections/7/install-helper", StatusCode::UNAUTHORIZED),
        (Method::DELETE, "connections/7/helper", StatusCode::UNAUTHORIZED),
        (Method::POST, "embedded/provision", StatusCode::UNAUTHORIZED),
    ] {
        let response = client
            .request(method, format!("{base}/{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{path}");
    }
    task.abort();
}
