use super::*;
use crate::app::{
    messenger::adapters::matrix::receive_connection,
    voice::{incoming::transport, listeners::matrix::{Fixture, LocalPeer}},
};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, put},
};
use serde_json::Value;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Server {
    signals: Vec<Value>,
    sent: Vec<String>,
    reject: bool,
    heard: bool,
    encrypted: bool,
}

type Shared = Arc<Mutex<Server>>;

async fn sync(State(state): State<Shared>) -> Json<Value> {
    tokio::time::sleep(Duration::from_millis(40)).await;
    let events = std::mem::take(&mut state.lock().unwrap().signals);
    Json(
        json!({"next_batch":Uuid::new_v4(),"rooms":{"join":{"!direct:test":{"timeline":{"events":events}}}}}),
    )
}

async fn send(
    State(state): State<Shared>,
    Path((room, kind, _)): Path<(String, String, String)>,
    Json(body): Json<Value>,
) -> Json<Value> {
    assert_eq!(room, "!direct:test");
    let event = |name: &str| {
        json!({"type":name,"event_id":format!("${}",Uuid::new_v4()),
        "sender":"@person:test","origin_server_ts":chrono::Utc::now().timestamp_millis(),
        "content":{"version":"1","call_id":body["call_id"],"party_id":"remote-phone"}})
    };
    state.lock().unwrap().sent.push(kind.clone());
    if kind == "m.call.invite" {
        assert_eq!(body["invitee"], "@person:test");
        assert_eq!(body["offer"]["type"], "offer");
        if state.lock().unwrap().reject {
            state.lock().unwrap().signals.push(event("m.call.reject"));
        } else {
            let (peer, sdp, mut audio) =
                transport::accept(body["offer"]["sdp"].as_str().unwrap(), vec![])
                    .await
                    .unwrap();
            let mut answer = event("m.call.answer");
            answer["content"]["answer"] = json!({"type":"answer","sdp":sdp});
            let mut foreign = event("m.call.hangup");
            foreign["sender"] = json!("@third:test");
            let mut other_device = event("m.call.hangup");
            other_device["content"]["party_id"] = json!("another-device");
            state
                .lock()
                .unwrap()
                .signals
                .extend([foreign, answer, other_device]);
            let hangup = event("m.call.hangup");
            tokio::spawn(async move {
                assert!(peer.connected().await);
                let frame: Vec<i16> = (0..480)
                    .map(|i| (8000.0 * (std::f32::consts::TAU * i as f32 / 48.0).sin()) as i16)
                    .collect();
                for _ in 0..30 {
                    audio.outgoing.send(frame.clone()).await.unwrap();
                }
                while let Some(samples) = audio.incoming.recv().await {
                    if samples.iter().any(|s| s.unsigned_abs() > 800) {
                        let mut server = state.lock().unwrap();
                        server.heard = true;
                        server.signals.push(hangup);
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
                peer.close().await;
            });
        }
    } else if kind == "m.call.select_answer" {
        assert_eq!(body["selected_party_id"], "remote-phone");
    }
    Json(json!({"event_id":"$sent"}))
}

async fn echo(listener: tokio::net::TcpListener) {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{accept_async, tungstenite::Message};
    let (stream, _) = listener.accept().await.unwrap();
    let mut socket = accept_async(stream).await.unwrap();
    let message = |value: Value| Message::Text(value.to_string().into());
    socket
        .send(message(json!({"type":"session.created"})))
        .await
        .unwrap();
    let mut sequence = 0;
    while let Some(Ok(Message::Text(text))) = socket.next().await {
        let request: Value = serde_json::from_str(&text).unwrap();
        let reply = match request["type"].as_str().unwrap() {
            "session.update" => json!({"type":"session.updated"}),
            "response.create" => json!({"type":"response.created","response":{"id":"echo"}}),
            "input_audio_buffer.append" => {
                sequence += 1;
                json!({"type":"response.output_audio.delta","response_id":"echo","item_id":"tone","delta":request["audio"]})
            }
            _ => continue,
        };
        if socket.send(message(reply)).await.is_err() {
            break;
        }
    }
    assert!(sequence > 0);
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and loopback HTTP"]
async fn postgres_voice_outbound_matrix_negotiates_once_and_handles_rejection() {
    crate::core::tls::install_default();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let (state, _, chat) = crate::app::voice::browser::tests::fixture(&pool).await;
    let key = state.encryption.as_deref().unwrap();
    let (agent,user):(i32,i32)=sqlx::query_as("SELECT a.id,a.user_id FROM agents a JOIN connections c ON c.agent_id=a.id JOIN messenger_rooms r ON r.connection_id=c.id WHERE r.id=$1")
        .bind(chat).fetch_one(&pool).await.unwrap();
    let provider = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    sqlx::query("UPDATE llm_providers SET base_url=$1 WHERE id=(SELECT l.llm_provider_id FROM llms l JOIN agents a ON split_part(a.voice,':',2)=l.id::text WHERE a.id=$2)")
        .bind(format!("http://{}/v1",provider.local_addr().unwrap())).bind(agent).execute(&pool).await.unwrap();
    let provider = tokio::spawn(echo(provider));
    let (code, connection, service, previous) = seed(&pool, agent, key).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let shared = Shared::default();
    let app = Router::new()
        .route(
            "/_matrix/client/v3/account/whoami",
            get(|| async { Json(json!({"user_id":"@bot:test"})) }),
        )
        .route(
            "/_matrix/client/v3/user/{user}/account_data/m.direct",
            get(|| async { Json(json!({"@person:test":["!direct:test"]})) }),
        )
        .route(
            "/_matrix/client/v3/rooms/{room}/joined_members",
            get(|| async { Json(json!({"joined":{"@person:test":{},"@bot:test":{}}})) }),
        )
        .route(
            "/_matrix/client/v3/rooms/{room}/send/{kind}/{txn}",
            put(send),
        )
        .route(
            "/_matrix/client/v3/rooms/{room}/state/m.room.encryption",
            get(|State(state): State<Shared>| async move {
                if state.lock().unwrap().encrypted {
                    axum::http::StatusCode::OK
                } else {
                    axum::http::StatusCode::NOT_FOUND
                }
            }),
        )
        .route("/_matrix/client/v3/sync", get(sync))
        .with_state(shared.clone());
    let http = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(json!(["internal", "matrix"]).to_string())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE services SET messenger_config=$2,global_params=jsonb_set(global_params,'{account,value}',to_jsonb('@bot:test'::text)) WHERE id=$1")
        .bind(service).bind(json!({"service":"matrix","settings":{"homeserver":base},"param_map":{"user_id":"account","token":"credential"}})).execute(&pool).await.unwrap();
    sqlx::query("UPDATE messenger_rooms SET external_id='!direct:test' WHERE connection_id=$1")
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE messenger_users SET external_id=CASE WHEN is_ai THEN '@bot:test' ELSE '@person:test' END WHERE service_id=$1").bind(service).execute(&pool).await.unwrap();
    let scope = Scope {
        connection_id: connection,
        service_id: service,
        agent_id: agent,
        protocol: "matrix",
    };
    let listener_state = state.clone();
    let receiver =
        tokio::spawn(async move { receive_connection(&listener_state, scope).await });
    tokio::time::timeout(Duration::from_secs(8),async{
        while !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM messenger_listener_state WHERE connection_id=$1 AND protocol_cursors ? 'matrix_account')")
            .bind(connection).fetch_one(&pool).await.unwrap(){
            assert!(!receiver.is_finished());
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await.unwrap();
    for (reject, encrypted) in [(false, false), (true, false), (false, true)] {
        shared.lock().unwrap().encrypted = encrypted;
        shared.lock().unwrap().reject = reject;
        let mut tx = pool.begin().await.unwrap();
        assert!(available(&mut tx, agent, Some(connection)).await.unwrap());
        let id = Uuid::new_v4();
        let args = || Request {
            room_id: "!direct:test".into(),
            service_code: Some(code.clone()),
            account_email: None,
        };
        let mut missing_service = args();
        missing_service.service_code = None;
        missing_service.account_email = Some("@bot:test".into());
        assert!(
            reserve(&mut tx, agent, user, None, id, missing_service, key, false)
                .await
                .is_err()
        );
        for request in [id, Uuid::new_v4()] {
            let reply = reserve(&mut tx, agent, user, None, request, args(), key, false)
                .await
                .unwrap();
            assert!(reply.contains(&id.to_string()));
        }
        let list = crate::app::voice::ownership::list_calls(&mut tx, agent, user, false)
            .await
            .unwrap();
        assert!(
            list.contains("room_id=!direct:test transport=matrix"),
            "{list}"
        );
        tx.commit().await.unwrap();
        tokio::time::timeout(
            Duration::from_secs(20),
            // The worker normally runs in a Tokio task. Keep its negotiation
            // future off the test stack while preserving the local peer scope.
            Fixture::with_local_peer(Box::pin(run(state.clone(), id))),
        )
        .await
        .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT status FROM voice_sessions WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap(),
            if encrypted { "ERROR" } else { "COMPLETED" }
        );
        let sent = std::mem::take(&mut shared.lock().unwrap().sent);
        if encrypted {
            assert!(sent.is_empty());
            continue;
        }
        if !reject {
            assert!(shared.lock().unwrap().heard);
        }
        assert_eq!(sent.iter().filter(|s| *s == "m.call.invite").count(), 1);
        assert_eq!(
            sent.iter().filter(|s| *s == "m.call.select_answer").count(),
            usize::from(!reject)
        );
        assert!(!sent.iter().any(|s| s == "m.call.hangup"));
    }
    tokio::time::timeout(Duration::from_secs(5), provider)
        .await
        .unwrap()
        .unwrap();
    receiver.abort();
    http.abort();
    sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(previous)
        .execute(&pool)
        .await
        .unwrap();
}
