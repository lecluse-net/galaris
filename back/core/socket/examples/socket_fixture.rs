//! Qualification only. Publisher and synthetic room policy are not built into the server.

use axum::{Router, http::HeaderValue};
use galaris_database::{Error, PgConnection, Settings, query_scalar};
use galaris_socket::{
    AvatarListener, Catalog, ChatCallEvents, ChatCallNotice, ChatCallStatus, ResourceRooms,
    RoomDecision, mount,
};
use galaris_user::access::{AccessAuthenticator, AccessIdentity};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    pin::Pin,
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{broadcast, mpsc},
};

#[derive(Deserialize)]
struct Inputs {
    database: Settings,
    auth_key: String,
    origin: String,
    room_owner: i32,
}

struct FixtureRooms {
    owner: i32,
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

fn synthetic_call_acl<'a>(
    db: &'a mut PgConnection,
    user: i32,
    privileges: &'a [String],
    room: &'a str,
) -> Pin<Box<dyn std::future::Future<Output = Result<bool, Error>> + Send + 'a>> {
    Box::pin(async move {
        query_scalar(
            "SELECT EXISTS(SELECT FROM public.synthetic_call_scope
                WHERE user_id=$1 AND room=$2::text::uuid AND required_privilege=ANY($3))",
        )
        .bind(user)
        .bind(room)
        .bind(privileges)
        .fetch_one(db)
        .await
    })
}

impl ResourceRooms for FixtureRooms {
    fn authorize<'a>(
        &'a self,
        identity: &'a AccessIdentity,
        room_type: &'a str,
        id: &'a str,
    ) -> RoomDecision<'a> {
        Box::pin(async move {
            if identity.user_id != self.owner || room_type != "FixtureRoom" {
                return false;
            }
            if id == "delayed" {
                self.started.notify_one();
                self.release.notified().await;
                return true;
            }
            id == "visible"
        })
    }
}

fn output(response: Value) -> std::io::Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{response}")?;
    stdout.flush()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut config_line = String::new();
    std::io::stdin().read_line(&mut config_line)?;
    let inputs: Inputs = serde_json::from_str(&config_line)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(run(inputs))
}

async fn run(inputs: Inputs) -> Result<(), Box<dyn std::error::Error>> {
    let pool =
        inputs
            .database
            .read_only_pool("galaris-socket-fixture", 4, Duration::from_secs(2))?;
    let verifier = Arc::new(AccessAuthenticator::new(&inputs.auth_key)?);
    let rooms = Arc::new(FixtureRooms {
        owner: inputs.room_owner,
        started: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    });
    let (router, hub) = mount(
        Router::new(),
        HeaderValue::from_str(&inputs.origin)?,
        Catalog::default().with_room("FixtureRoom"),
        pool.clone(),
        verifier,
        rooms.clone(),
    );
    let avatar = AvatarListener::start(&hub, inputs.database);
    let (call_publisher, call_receiver) = broadcast::channel(16);
    let calls = hub.listen_chat_calls(ChatCallEvents {
        notices: call_receiver,
        room_access: synthetic_call_acl,
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = listener.local_addr()?;
    let (shutdown, shutdown_requested) = tokio::sync::oneshot::channel();
    let http = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = shutdown_requested.await;
            })
            .await
    });
    output(json!({"endpoint": endpoint.to_string()}))?;

    let (writer, mut reader) = mpsc::channel::<Value>(1);
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let Ok(command) = serde_json::from_str::<Value>(&line) else {
                break;
            };
            if writer.blocking_send(command).is_err() {
                break;
            }
        }
    });
    while let Some(command) = reader.recv().await {
        let response = match command.get("command").and_then(Value::as_str) {
            Some("avatar") => {
                json!({"delivered": hub.emit_avatar_changed(inputs.room_owner).await})
            }
            Some("check") => {
                hub.check_sessions().await;
                json!({})
            }
            Some("chat_call_fixture") => {
                let notice = command["room_id"]
                    .as_str()
                    .zip(command["call_id"].as_str())
                    .zip(match command["status"].as_str() {
                        Some("active") => Some(ChatCallStatus::Active),
                        Some("stopping") => Some(ChatCallStatus::Stopping),
                        Some("ended") => Some(ChatCallStatus::Ended),
                        _ => None,
                    })
                    .map(|((room_id, call_id), status)| ChatCallNotice {
                        room_id: room_id.into(),
                        call_id: call_id.into(),
                        status,
                    });
                json!({"queued": notice.is_some_and(|notice| call_publisher.send(notice).is_ok())})
            }
            Some("displayed") => {
                let room = command
                    .get("room")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                json!({"displayed": hub.is_room_displayed_by_user(inputs.room_owner, room)})
            }
            Some("authorize_started") => {
                tokio::time::timeout(Duration::from_secs(3), rooms.started.notified()).await?;
                json!({})
            }
            Some("authorize_release") => {
                rooms.release.notify_one();
                json!({})
            }
            Some("avatar_listener") => {
                let ready = command
                    .get("ready")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let mut status = avatar.status();
                tokio::time::timeout(
                    Duration::from_secs(5),
                    status.wait_for(|status| status.connected == ready),
                )
                .await??;
                json!({})
            }
            Some("stop") => break,
            _ => json!({"error": "invalid command"}),
        };
        output(response)?;
    }
    drop(call_publisher);
    calls.await?;
    avatar.stop().await;
    hub.close().await;
    let _ = shutdown.send(());
    http.await??;
    pool.close().await;
    Ok(())
}
