use super::*;
use sqlx::PgPool;
use tokio::net::TcpListener;

#[tokio::test]
async fn public_client_accepts_only_loopback_redirects_and_no_anonymous_writes() {
    let app = crate::app::connection::test_routes("https://app.example.invalid/".into())
        .with_state(AppState {
            pool: PgPool::connect_lazy("postgres://localhost/unused").unwrap(),
            encryption: None,
            secure_cookies: false,
            shutdown: Default::default(),
        });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let get = |suffix: &str| {
        client
            .get(format!("{base}{METADATA}{suffix}"))
            .header("Host", "other.example.invalid")
            .send()
    };
    let public: Value = get("").await.unwrap().json().await.unwrap();
    assert_eq!(
        public,
        json!({
            "client_id": "https://app.example.invalid/api/connections/oauth/client-metadata",
            "client_name": "Galaris",
            "redirect_uris": ["https://app.example.invalid/connection/oauth-callback", "http://127.0.0.1:3334/oauth/callback"],
            "grant_types": ["authorization_code", "refresh_token", "urn:ietf:params:oauth:grant-type:device_code"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        })
    );
    for (suffix, callback) in [
        (
            "/loopback/http/localhost/8484",
            "http://localhost:8484/connection/oauth-callback",
        ),
        (
            "/loopback/https/::1/443",
            "https://[::1]/connection/oauth-callback",
        ),
        (
            "/loopback/http/127.0.0.1/80",
            "http://127.0.0.1/connection/oauth-callback",
        ),
    ] {
        let local: Value = get(suffix).await.unwrap().json().await.unwrap();
        assert_eq!(
            local["client_id"],
            format!("https://app.example.invalid{METADATA}{suffix}")
        );
        assert_eq!(local["redirect_uris"], json!([callback]));
    }
    for suffix in [
        "http/other.example.invalid/80",
        "ftp/localhost/80",
        "http/localhost/0",
        "http/localhost/65536",
    ] {
        assert_eq!(
            get(&format!("/loopback/{suffix}")).await.unwrap().status(),
            422
        );
    }
    assert_eq!(
        client
            .post(format!("{base}/api/connections"))
            .json(&json!({"service_id":1,"agent_id":2}))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    server.abort();
}
