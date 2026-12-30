use super::*;
use sha2::{Digest, Sha256};
use std::{
    net::SocketAddr,
    sync::atomic::{AtomicUsize, Ordering},
};

#[derive(Default)]
pub(in crate::app::llm::provider_router::tests) struct Gate {
    exchange: AtomicUsize,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

pub(in crate::app::llm::provider_router::tests) async fn issuer()
-> (SocketAddr, Arc<Gate>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(Gate::default());
    let issuer_gate = gate.clone();
    let app=Router::new()
        .route("/backend-api/wham/usage", get(|headers: axum::http::HeaderMap| async move {
            assert_eq!(headers["authorization"], "Bearer synthetic-staged");
            Json(json!({"rate_limit":{"primary_window":{"used_percent":18}}}))
        }))
        .route("/api/accounts/deviceauth/usercode",post(|Json(body):Json<Value>|async move{
            assert!(body["client_id"].is_string());
            Json(json!({"device_auth_id":"synthetic-device".repeat(501),"user_code":"SYN-123".repeat(19),"interval":"90","expires_in":"2000"}))
        }))
        .route("/api/accounts/deviceauth/token",post(move |Json(body):Json<Value>|{
            let attempts=attempts.clone();
            async move {
                assert_eq!(body,json!({"device_auth_id":"synthetic-device".repeat(501),"user_code":"SYN-123".repeat(19)}));
                if attempts.fetch_add(1,Ordering::SeqCst)==0 {
                    return (StatusCode::FORBIDDEN,Json(Value::Null));
                }
                (StatusCode::OK,Json(json!({"authorization_code":"synthetic-code","code_verifier":"synthetic-verifier"})))
            }
        }))
        .route("/oauth/token",post(move |body:String|{
            let gate = issuer_gate.clone();
            async move {
            let pairs=url::form_urlencoded::parse(body.as_bytes()).into_owned().collect::<std::collections::HashMap<_,_>>();
            assert_eq!(pairs["grant_type"],"authorization_code");
            assert_eq!(pairs["code"],"synthetic-code");
            assert_eq!(pairs["code_verifier"],"synthetic-verifier");
            assert_eq!(pairs["redirect_uri"],"https://auth.openai.com/deviceauth/callback");
            if gate.exchange.fetch_add(1,Ordering::SeqCst)==1 {
                gate.entered.notify_one();
                gate.release.notified().await;
            }
            Json(json!({"access_token":"synthetic-bearer","refresh_token":"synthetic-refresh","expires_in":3600}))
            }
        }));
    (
        address,
        gate,
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
    )
}

pub(super) async fn exchange(
    pool: &PgPool,
    client: &reqwest::Client,
    url: &str,
    id: i32,
    privileged: &str,
    personal: &str,
    editor: i32,
    owner: i32,
    gate: &Gate,
) {
    let login = || {
        client
            .post(format!("{url}/device"))
            .bearer_auth(privileged)
            .json(&json!({"on_behalf_of":owner}))
    };
    let poll = |who: &str, delegate: Option<i32>| {
        client.post(format!("{url}/device/poll")).bearer_auth(who)
        .json(&json!({"device_auth_id":"synthetic-device".repeat(501),"user_code":"SYN-123".repeat(19),"on_behalf_of":delegate}))
    };
    let challenge = json_response(login(), StatusCode::OK).await;
    assert_eq!(
        challenge,
        json!({"device_auth_id":"synthetic-device".repeat(501),"user_code":"SYN-123".repeat(19),"interval":90,
        "expires_in":2000,"verification_uri":"https://auth.openai.com/codex/device"})
    );
    let saved: Value =
        sqlx::query_scalar("SELECT oauth_device_challenge FROM llm_providers WHERE id=$1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(
        saved["digest"],
        hex::encode(Sha256::digest(format!(
            "{}\0{}",
            "synthetic-device".repeat(501),
            "SYN-123".repeat(19)
        )))
    );
    assert_eq!(saved["delegation"], json!({"actor":editor,"owner":owner}));
    assert!(!saved.to_string().contains("SYN-123"));
    json_response(poll(personal, None), StatusCode::CONFLICT).await;
    let pending = json_response(poll(privileged, Some(owner)), StatusCode::OK).await;
    assert_eq!(pending, json!({"status":"pending","oauth_connected":false}));
    // Python persisted floating-point expiry times. Those grants remain valid.
    sqlx::query("UPDATE llm_providers SET oauth_device_challenge=jsonb_set(oauth_device_challenge,'{expires}',to_jsonb(extract(epoch from now())+300.5)) WHERE id=$1")
        .bind(id).execute(pool).await.unwrap();
    let connected = json_response(poll(privileged, Some(owner)), StatusCode::OK).await;
    assert_eq!(
        connected,
        json!({"status":"connected","oauth_connected":true})
    );
    let encrypted:String=sqlx::query_scalar("SELECT oauth_credentials FROM llm_providers WHERE id=$1 AND oauth_device_challenge IS NULL")
        .bind(id).fetch_one(pool).await.unwrap();
    assert!(!encrypted.contains("synthetic-"));
    let key =
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap();
    let credentials: Value = serde_json::from_str(&key.decrypt(&encrypted).unwrap()).unwrap();
    assert_eq!(credentials["access_token"], "synthetic-bearer");
    assert_eq!(credentials["refresh_token"], "synthetic-refresh");
    json_response(poll(privileged, Some(owner)), StatusCode::CONFLICT).await;
    json_response(login(), StatusCode::OK).await;
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        tokio::join!(
            json_response(poll(privileged, Some(owner)), StatusCode::CONFLICT),
            async {
                gate.entered.notified().await;
                json_response(
                    client.delete(url).bearer_auth(personal),
                    StatusCode::NO_CONTENT,
                )
                .await;
                gate.release.notify_one();
            }
        );
    })
    .await
    .unwrap();
    assert!(sqlx::query_scalar::<_,bool>("SELECT oauth_credentials IS NULL AND oauth_device_challenge IS NULL FROM llm_providers WHERE id=$1")
        .bind(id).fetch_one(pool).await.unwrap());
}
