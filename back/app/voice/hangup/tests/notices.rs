use axum::http::StatusCode;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use socketioxide::SocketIo;
use sqlx::PgPool;
use tokio::{
    net::TcpStream,
    task::JoinHandle,
    time::{Duration, timeout},
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::voice::history_notice,
    core::{
        http::AppState,
        user::Actor,
        websocket::{self, Registry},
    },
};

const EVENT: &str = "voice_conversation.update";
static REGISTRY: Registry = Registry {
    rooms: &[],
    events: &[history_notice::EVENTS],
    other_subjects: &[],
    notification_subjects: &[],
};

type Wire = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub(super) struct Clients {
    owner: Wire,
    other: Wire,
    owner_role: i32,
    other_role: i32,
    owner_token: String,
    other_token: String,
    http: reqwest::Client,
    address: String,
    io: SocketIo,
    shutdown: CancellationToken,
    server: JoinHandle<()>,
}

impl Clients {
    pub(super) async fn attach(pool: &PgPool, owner: i32, other: i32) -> Self {
        let (owner_role, owner_token) = credential(pool, owner, &["VOICE_HISTORY_ACCESS"]).await;
        let (other_role, other_token) = credential(
            pool,
            other,
            &[
                "VOICE_HISTORY_ACCESS",
                "VOICE_HISTORY_CONTROL",
                "AGENT_MANAGE_ALL",
            ],
        )
        .await;
        let shutdown = CancellationToken::new();
        let state = AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: None,
            shutdown: shutdown.clone(),
        };
        for token in [&owner_token, &other_token] {
            assert!(
                Actor::authenticate(&state, &axum::http::HeaderMap::new(), token)
                    .await
                    .is_ok()
            );
        }
        let routes = crate::app::voice::history_routes().with_state(state.clone());
        let (router, io) = websocket::attach(routes, state, "https://example.invalid", &REGISTRY);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let url = format!("ws://{address}/socket.io/?EIO=4&transport=websocket");
        let stop = shutdown.clone();
        let server = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(stop.cancelled_owned())
                .await
                .unwrap();
        });
        Self {
            owner: connect(&url, &owner_token).await,
            other: connect(&url, &other_token).await,
            owner_role,
            other_role,
            owner_token,
            other_token,
            http: {
                #[allow(deprecated)]
                let _ = rustls::crypto::ring::default_provider().install_default();
                reqwest::Client::builder().no_proxy().build().unwrap()
            },
            address,
            io,
            shutdown,
            server,
        }
    }

    pub(super) async fn revoke_global_scope(&self, pool: &PgPool) {
        sqlx::query("DELETE FROM public.role_privileges
                     WHERE role_id=$1 AND privilege_id=(SELECT id FROM public.privileges WHERE code='AGENT_MANAGE_ALL')")
            .bind(self.other_role).execute(pool).await.unwrap();
    }

    pub(super) async fn allow_control(&self, pool: &PgPool) {
        sqlx::query(
            "INSERT INTO public.role_privileges(role_id,privilege_id)
            SELECT $1,id FROM public.privileges WHERE code='VOICE_HISTORY_CONTROL'",
        )
        .bind(self.owner_role)
        .execute(pool)
        .await
        .unwrap();
    }

    pub(super) async fn revoke_control(&self, pool: &PgPool) {
        sqlx::query(
            "DELETE FROM public.role_privileges WHERE role_id=$1
            AND privilege_id=(SELECT id FROM public.privileges WHERE code='VOICE_HISTORY_CONTROL')",
        )
        .bind(self.owner_role)
        .execute(pool)
        .await
        .unwrap();
    }

    fn route(&self, round: Uuid) -> reqwest::RequestBuilder {
        self.http.post(format!(
            "http://{}/api/voice/conversations/turns/{round}/force-hangup",
            self.address
        ))
    }

    pub(super) async fn assert_unauthenticated(&self, round: Uuid) {
        let response = self.route(round).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    pub(super) async fn stop(&self, round: Uuid, expected: StatusCode) -> Value {
        let response = self
            .route(round)
            .bearer_auth(&self.owner_token)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, expected, "{body}");
        serde_json::from_str(&body).unwrap()
    }

    pub(super) async fn assert_outside_scope(&self, round: Uuid) {
        let response = self
            .route(round)
            .bearer_auth(&self.other_token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    pub(super) async fn assert_silent(&mut self) {
        let (own, other) = tokio::join!(
            timeout(Duration::from_millis(220), next_packet(&mut self.owner)),
            timeout(Duration::from_millis(220), next_packet(&mut self.other)),
        );
        assert!(own.is_err(), "unexpected scoped event: {own:?}");
        assert!(other.is_err(), "unexpected unscoped event: {other:?}");
    }

    pub(super) async fn assert_owner_update(&mut self, session: Uuid) {
        let raw = packet(&mut self.owner).await;
        let message: Value = serde_json::from_str(raw.strip_prefix("42").unwrap()).unwrap();
        assert_eq!(message[0], EVENT);
        assert_eq!(
            message[1]["data"],
            json!({"id":session,"status":"CANCELLED"})
        );
        self.assert_silent().await;
    }

    pub(super) async fn finish(self) {
        drop((self.owner, self.other));
        self.io.close().await;
        self.shutdown.cancel();
        self.server.await.unwrap();
    }
}

async fn credential(pool: &PgPool, user: i32, grants: &[&str]) -> (i32, String) {
    let tag = Uuid::new_v4().simple().to_string();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(&tag)
        .fetch_one(pool)
        .await
        .unwrap();
    let inserted = sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code=ANY($2)",
    )
    .bind(role)
    .bind(grants)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(inserted.rows_affected(), grants.len() as u64);
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    let token = format!("ut_voice_notice_{tag}");
    sqlx::query(
        "INSERT INTO public.user_tokens(user_id,token_encrypted,token_hash,enabled)
                 VALUES($1,'synthetic',$2,true)",
    )
    .bind(user)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(pool)
    .await
    .unwrap();
    (role, token)
}

async fn packet(socket: &mut Wire) -> String {
    timeout(Duration::from_secs(5), next_packet(socket))
        .await
        .unwrap()
        .unwrap()
}

async fn next_packet(socket: &mut Wire) -> Option<String> {
    loop {
        let frame = socket
            .next()
            .await?
            .unwrap()
            .into_text()
            .unwrap()
            .to_string();
        if let Some(payload) = frame.strip_prefix('2') {
            socket
                .send(Message::Text(format!("3{payload}").into()))
                .await
                .unwrap();
        } else {
            return Some(frame);
        }
    }
}

async fn connect(url: &str, token: &str) -> Wire {
    for _ in 0..15 {
        let (mut socket, _) = connect_async(url).await.unwrap();
        assert!(packet(&mut socket).await.starts_with('0'));
        socket
            .send(Message::Text(
                format!("40{}", json!({"token":token,"events":[EVENT]})).into(),
            ))
            .await
            .unwrap();
        let reply = packet(&mut socket).await;
        if reply.starts_with("42[\"welcome\"") {
            let ack = packet(&mut socket).await;
            assert!(ack.starts_with("40"), "unexpected socket ack: {ack}");
            return socket;
        }
        if reply.starts_with("40") {
            let welcome = packet(&mut socket).await;
            assert!(
                welcome.starts_with("42[\"welcome\""),
                "unexpected welcome: {welcome}"
            );
            return socket;
        }
        assert!(
            reply.contains("Realtime temporarily unavailable"),
            "unexpected socket reply: {reply}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    panic!("Socket.IO relay never connected")
}
