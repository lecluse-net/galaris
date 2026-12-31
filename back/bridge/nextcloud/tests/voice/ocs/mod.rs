use super::*;
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use serde_json::json;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Fixture {
    outgoing: bool,
    answered: bool,
    notified: usize,
    entered: usize,
    dropped: usize,
    closed: usize,
    stranger: bool,
    denied: bool,
    partial: bool,
    conflict: bool,
}

fn room() -> Value {
    json!({"token":"test","hasCall":true,"actorId":"local","permissions":16})
}

async fn mock(
    State(mock): State<Arc<Mutex<Fixture>>>,
    uri: Uri,
    method: Method,
    headers: HeaderMap,
    body: String,
) -> Response {
    let path = uri.path_and_query().unwrap().as_str();
    if path == "/cloud/login" {
        if method == Method::GET {
            return (
                [("set-cookie", "sid=initial; Path=/cloud")],
                format!(
                    r#"{}<input name="requesttoken" value="sample">"#,
                    " ".repeat(1_048_577)
                ),
            )
                .into_response();
        }
        assert_eq!(headers["cookie"], "sid=initial");
        assert_eq!(headers["requesttoken"], "sample");
        assert!(body.contains("user=agent&password=example"));
        return (
            StatusCode::SEE_OTHER,
            [
                ("location", "/cloud/home"),
                ("set-cookie", "sid=authenticated; Path=/cloud"),
            ],
        )
            .into_response();
    }
    assert_eq!(headers["ocs-apirequest"], "true");
    let path = path
        .strip_prefix("/cloud/ocs/v2.php/apps/spreed/api/")
        .unwrap();
    let mut state = mock.lock().unwrap();
    if headers.contains_key("authorization") {
        assert!(
            method == Method::GET
                && matches!(path, "v4/room" | "v4/call/test" | "v4/call/no%20peer")
        );
    } else {
        assert_eq!(headers["cookie"], "sid=authenticated");
    }
    let payload = match (method, path) {
        (Method::GET, "v4/room") => {
            let mut rows = vec![json!({"token":"no peer","hasCall":true}); 16];
            rows.extend([
                room(),
                json!({"token":"inactive","hasCall":false}),
                json!({"token":"blocked","hasCall":true,"permissions":1}),
                json!({"token":"../untrusted","hasCall":true}),
            ]);
            Value::Array(rows)
        }
        (Method::GET, "v4/call/no%20peer") => json!([]),
        (Method::GET, "v4/room/test") => {
            let mut data = room();
            data["hasCall"] = json!(!state.outgoing);
            data
        }
        (Method::GET, "v4/room/test/participants") => {
            let remote = if state.stranger { "stranger" } else { "human" };
            json!([{"actorId":"local","attendeeId":123},{"actorId":remote,"attendeeId":"234"}])
        }
        (Method::POST, "v4/call/test/ring/234") => {
            assert!(body.is_empty());
            state.notified += 1;
            json!([])
        }
        (Method::GET, "v4/call/test") => {
            if state.outgoing && !state.answered {
                json!([{"actorId":"local"}])
            } else if state.stranger {
                json!([{"actorId":"human"},{"actorId":"stranger"}])
            } else {
                json!([{"actorId":"local"},{"actorId":"human","actorType":"users","sessionId":"private-session"}])
            }
        }
        (Method::POST, "v4/room/test/participants/active") => {
            if state.partial {
                return "incomplete".into_response();
            }
            if state.conflict {
                return StatusCode::CONFLICT.into_response();
            }
            json!({"sessionId":"active","permissions":if state.denied {1} else {0}})
        }
        (Method::GET, "v3/signaling/settings?token=test") => json!({"server":"wss://example.test"}),
        (Method::POST, "v4/call/test") => {
            assert_eq!(
                body,
                format!("flags=3&silent={}&recordingConsent=false", !state.outgoing)
            );
            state.entered += 1;
            json!([])
        }
        (Method::DELETE, "v4/call/test?all=false") => {
            state.dropped += 1;
            if state.dropped == 1 {
                return Response::new(axum::body::Body::from_stream(
                    futures_util::stream::pending::<Result<axum::body::Bytes, std::io::Error>>(),
                ));
            }
            return Json(json!({"ocs":{"meta":{"status":"failure","statuscode":403},"data":[]}}))
                .into_response();
        }
        (Method::DELETE, "v4/room/test/participants/active") => {
            state.closed += 1;
            json!([])
        }
        _ => panic!("unexpected path {path}"),
    };
    Json(json!({"ocs":{"meta":{"statuscode":200},"data":payload}})).into_response()
}

#[tokio::test]
async fn talk_ocs_rechecks_peer_and_permission_and_closes_partial_sessions() {
    crate::core::tls::install_default();
    let state = Arc::new(Mutex::new(Fixture::default()));
    let app = Router::new().fallback(mock).with_state(state.clone());
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/cloud", tcp.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    let api = || Ocs {
        base: base.clone(),
        login: "agent".into(),
        password: "example".into(),
        web: false,
        cookies: Default::default(),
        client: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
    };
    let rings = poll(&api()).await.unwrap();
    assert_eq!(rings.len(), 1);
    let ring = &rings[0];
    assert_eq!(ring.remote, "human");
    assert_eq!(ring.local, "local");
    assert!(!ring.external.contains("private-session"));
    assert_eq!(ring.external, poll(&api()).await.unwrap()[0].external);
    let mut joined = open(api(), &ring.room, &ring.remote, Direction::Incoming)
        .await
        .unwrap();
    assert_eq!(joined.session, "active");
    assert_eq!(joined.settings["server"], "wss://example.test");
    enter(&mut joined).await.unwrap();
    state.lock().unwrap().stranger = true;
    assert!(ping(&joined).await.is_err());
    assert!(enter(&mut joined).await.is_err());
    let cleanup = leave(joined, Duration::from_secs(2));
    tokio::time::timeout(Duration::from_secs(1), async {
        while state.lock().unwrap().closed == 0 {
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    assert!(!cleanup.is_finished(), "the call DELETE is still stalled");
    assert!(
        open(api(), "test", "human", Direction::Incoming)
            .await
            .is_err()
    );
    state.lock().unwrap().stranger = false;
    state.lock().unwrap().denied = true;
    assert!(
        open(api(), "test", "human", Direction::Incoming)
            .await
            .is_err()
    );
    state.lock().unwrap().partial = true;
    assert!(
        open(api(), "test", "human", Direction::Incoming)
            .await
            .is_err()
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while state.lock().unwrap().closed < 4 {
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    assert_eq!(state.lock().unwrap().closed, 4);
    state.lock().unwrap().partial = false;
    state.lock().unwrap().conflict = true;
    assert!(
        open(api(), "test", "human", Direction::Incoming)
            .await
            .is_err()
    );
    {
        let mut server = state.lock().unwrap();
        server.conflict = false;
        server.partial = false;
        server.denied = false;
    }
    assert!(
        open(api(), "test", "human", Direction::Outgoing)
            .await
            .is_err()
    );
    state.lock().unwrap().outgoing = true;
    let mut dial = open(api(), "test", "human", Direction::Outgoing)
        .await
        .unwrap();
    state.lock().unwrap().stranger = true;
    assert!(enter(&mut dial).await.is_err());
    leave(dial, Duration::ZERO).await.unwrap();
    assert_eq!(state.lock().unwrap().dropped, 1);
    state.lock().unwrap().stranger = false;
    let mut dial = open(api(), "test", "human", Direction::Outgoing)
        .await
        .unwrap();
    enter(&mut dial).await.unwrap();
    assert!(enter(&mut dial).await.is_err());
    assert!(notify_if_waiting(&dial).await.unwrap());
    state.lock().unwrap().answered = true;
    notify_until_answer(&dial).await.unwrap();
    state.lock().unwrap().stranger = true;
    assert!(notify_if_waiting(&dial).await.is_err());
    leave(dial, Duration::ZERO).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), cleanup).await.unwrap().unwrap();
    assert_eq!(state.lock().unwrap().notified, 1);
    task.abort();
    let summary = state.lock().unwrap();
    assert_eq!(
        (summary.entered, summary.dropped, summary.closed),
        (2, 2, 6)
    );
}
