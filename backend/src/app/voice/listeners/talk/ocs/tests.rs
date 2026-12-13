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
                r#"<input name="requesttoken" value="sample">"#,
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
        assert!(method == Method::GET && matches!(path, "v4/room" | "v4/call/test"));
    } else {
        assert_eq!(headers["cookie"], "sid=authenticated");
    }
    let payload = match (method, path) {
        (Method::GET, "v4/room") => json!([room(),{"token":"inactive","hasCall":false},
           {"token":"blocked","hasCall":true,"permissions":1},{"token":"../untrusted","hasCall":true}]),
        (Method::GET, "v4/room/test") => room(),
        (Method::GET, "v4/call/test") => {
            if state.stranger {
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
            assert_eq!(body, "flags=3&silent=true&recordingConsent=false");
            state.entered += 1;
            json!([])
        }
        (Method::DELETE, "v4/call/test?all=false") => {
            state.dropped += 1;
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
    let _ = rustls::crypto::ring::default_provider().install_default();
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
    let joined = open(api(), &ring.room, &ring.remote).await.unwrap();
    assert_eq!(joined.session, "active");
    assert_eq!(joined.settings["server"], "wss://example.test");
    enter(&joined).await.unwrap();
    state.lock().unwrap().stranger = true;
    assert!(ping(&joined).await.is_err());
    assert!(enter(&joined).await.is_err());
    leave(&joined).await;
    assert!(open(api(), "test", "human").await.is_err());
    state.lock().unwrap().stranger = false;
    state.lock().unwrap().denied = true;
    assert!(open(api(), "test", "human").await.is_err());
    state.lock().unwrap().partial = true;
    assert!(open(api(), "test", "human").await.is_err());
    assert_eq!(state.lock().unwrap().closed, 4);
    state.lock().unwrap().partial = false;
    state.lock().unwrap().conflict = true;
    assert!(open(api(), "test", "human").await.is_err());
    task.abort();
    let summary = state.lock().unwrap();
    assert_eq!(
        (summary.entered, summary.dropped, summary.closed),
        (1, 1, 4)
    );
}
