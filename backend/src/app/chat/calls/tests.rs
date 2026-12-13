use super::*;
use crate::{
    app::chat::{
        message_router::tests::session_token,
        push_delivery::tests::{Fixture, test_pool},
    },
    core::params::{self, crypto::Encryption},
};
use futures_util::{SinkExt, StreamExt};
use tokio::time::{Duration, sleep, timeout};
use tokio_tungstenite::{accept_async, tungstenite::Message};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and loopback UDP"]
async fn postgres_chat_browser_calls_bind_the_live_room_and_close_idempotently() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let pool = test_pool().await;
    let member = Fixture::new(&pool).await;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let cipher = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &cipher).await.unwrap();
    let email: String = sqlx::query_scalar("SELECT email FROM users WHERE id=$1")
        .bind(member.viewer)
        .fetch_one(&pool)
        .await
        .unwrap();
    let token = session_token(&pool, member.viewer, &email, member.role, &key).await;

    let rt = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", rt.local_addr().unwrap());
    let (hello, greeted) = tokio::sync::oneshot::channel();
    let provider = tokio::spawn(async move {
        let (socket, _) = rt.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        for (send, expect) in [
            ("session.created", "session.update"),
            ("session.updated", "response.create"),
        ] {
            ws.send(Message::Text(json!({"type":send}).to_string().into()))
                .await
                .unwrap();
            let message: Value =
                serde_json::from_slice(&ws.next().await.unwrap().unwrap().into_data()).unwrap();
            assert_eq!(message["type"], expect);
        }
        hello.send(()).unwrap();
        while ws.next().await.is_some_and(|item| item.is_ok()) {}
    });
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/chat/rooms/{}/calls",
        server.local_addr().unwrap(),
        member.room
    );
    let app = configured(|setting, default| {
        match setting {
            "APP_ENV" => "dev",
            "WEBRTC_TURN_MODE" => "external",
            // No external traffic. The backend gathers local UDP candidates only.
            "WEBRTC_ICE_URLS" => "stuns:127.0.0.1:1",
            _ => default,
        }
        .into()
    })
    .with_state(AppState {
        pool: pool.clone(),
        encryption: Some(cipher.clone()),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    });
    let handle = tokio::spawn(async move { axum::serve(server, app).await.unwrap() });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let request = async |method: reqwest::Method, path: &str, args: Value| {
        let response = client
            .request(method, format!("{base}{path}"))
            .bearer_auth(&token)
            .json(&args)
            .send()
            .await
            .unwrap();
        let status = response.status();
        (status, response.json::<Value>().await.unwrap())
    };
    use reqwest::Method;
    let initial = json!({"sdp":"v=0"});
    assert_eq!(
        request(Method::POST, "", initial.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    member.grant("CHAT_CALL", true).await;
    member.grant("CHAT_ACCESS", false).await;
    member.grant("AGENT_MANAGE_ALL", false).await;
    assert_eq!(
        request(Method::POST, "", initial).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let code = format!("voice-{}", Uuid::new_v4().simple());
    sqlx::query("WITH provider AS (
        INSERT INTO llm_providers(name,base_url,provider_type,api_key) VALUES($1,$2,'openai-api',$3) RETURNING id
        ), model AS (
        INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
          SELECT id,$1,'demo','Demo','speech','[\"realtime_conversation\",\"speech\"]' FROM provider RETURNING id
        ) UPDATE agents SET voice='realtime:'||model.id::text||':echo' FROM model
          WHERE agents.id=(SELECT agent_id FROM messenger_users WHERE id=$4)")
        .bind(code).bind(endpoint).bind(cipher.encrypt("synthetic-browser-key")).bind(member.sender).execute(&pool).await.unwrap();
    assert_eq!(
        request(Method::GET, "/status", Value::Null).await.1["available"],
        true
    );
    let (peer, sdp, _audio) = transport::offer_for_test().await;
    let initial = sdp
        .lines()
        .filter(|line| !line.starts_with("a=candidate:") && *line != "a=end-of-candidates")
        .map(|line| format!("{line}\r\n"))
        .collect::<String>();
    let offer = json!({"sdp":initial,"type":"offer","language":"fr"});
    let (status, answer) = request(Method::POST, "", offer.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    let id = answer["call_id"].as_str().unwrap();
    let current = format!("/{id}");
    let ice = format!("{current}/candidates");
    assert_eq!(
        request(Method::POST, "", offer).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(Method::DELETE, "/stale", Value::Null).await.0,
        StatusCode::OK
    );
    let active = request(Method::GET, "/active", Value::Null).await.1;
    assert_eq!(active["call_id"], id);
    assert!(active["started_at"].as_f64().unwrap() > 0.);
    assert_eq!(
        request(Method::POST, "/stale/candidates", json!({}))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(Method::POST, &ice, json!({"candidates":[]}))
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let line = sdp
        .lines()
        .find_map(|s| s.strip_prefix("a=candidate:"))
        .unwrap();
    let candidate =
        json!({"candidate":format!("candidate:{line}"),"sdp_mid":"0","sdp_m_line_index":0});
    assert_eq!(
        request(Method::POST, &ice, candidate.clone()).await.0,
        StatusCode::OK
    );
    assert_eq!(
        request(Method::POST, &ice, json!({"candidates":[candidate,{}]}))
            .await
            .0,
        StatusCode::OK
    );
    peer.answer_for_test(answer["sdp"].as_str().unwrap()).await;
    timeout(Duration::from_secs(10), greeted)
        .await
        .unwrap()
        .unwrap();
    for _ in 0..2 {
        assert_eq!(
            request(Method::DELETE, &current, Value::Null).await,
            (StatusCode::OK, json!({"ok":true}))
        );
    }
    assert!(
        request(Method::GET, "/active", Value::Null)
            .await
            .1
            .is_null()
    );
    assert_eq!(
        request(Method::POST, &ice, json!({})).await.0,
        StatusCode::NOT_FOUND
    );
    timeout(Duration::from_secs(8),async{
        loop{
            if sqlx::query_scalar::<_,bool>("SELECT status='COMPLETED' FROM voice_sessions WHERE 'voice-'||id::text=$1 AND messenger_room_id=$2")
                .bind(id).bind(member.room).fetch_one(&pool).await.unwrap(){break;}
            sleep(Duration::from_millis(30)).await;
        }
    }).await.unwrap();
    peer.close().await;
    handle.abort();
    provider.abort();
}
