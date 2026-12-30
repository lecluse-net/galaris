use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};
use tokio_util::sync::CancellationToken;

#[test]
fn editor_resources_stay_below_the_session_prefix() {
    assert_eq!(encode_path("out/série #1.js").unwrap(), "out/s%C3%A9rie%20%231.js");
    assert_eq!(encode_path("out/\x7f.js").unwrap(), "out/%7F.js");
    for invalid in ["../other", "%2e%2e/config", "x%2f..%2fuser", "src%5cfile", "/host", "src%00"] {
        assert!(encode_path(invalid).is_err(), "{invalid}");
    }
}

fn state() -> AppState {
    AppState {
        pool: sqlx::PgPool::connect_lazy("postgres://localhost/unused").unwrap(),
        encryption: None,
        shutdown: CancellationToken::new(),
        secure_cookies: true,
    }
}

#[tokio::test]
async fn editor_rejects_missing_or_ambiguous_scoped_cookies() {
    let mut headers = HeaderMap::new();
    headers.insert(header::COOKIE, "unrelated=secret".parse().unwrap());
    assert!(Gate::new(state(), Uuid::nil(), &headers).is_err());
    headers.append(header::COOKIE, "galaris_code=first".parse().unwrap());
    let gate = Gate::new(state(), Uuid::nil(), &headers).unwrap();
    assert_eq!(gate.cookie, digest("first"));
    headers.append(header::COOKIE, "galaris_code=first".parse().unwrap());
    assert!(Gate::new(state(), Uuid::nil(), &headers).is_ok());
    headers.append(header::COOKIE, "galaris_code=second".parse().unwrap());
    assert!(Gate::new(state(), Uuid::nil(), &headers).is_err());
}

#[tokio::test]
async fn stalled_editor_authorization_closes_all_waiting_streams() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut app = state();
    app.pool = sqlx::PgPool::connect_lazy(&format!(
        "postgres://synthetic@{}/unused", listener.local_addr().unwrap()
    )).unwrap();
    let gate = Gate { state: app, id: Uuid::new_v4(), cookie: digest("synthetic") };
    // Accept the connection without completing the database handshake.
    let check = gate.recheck(Duration::from_millis(100)).boxed().shared();
    timeout(Duration::from_secs(3), async {
        let ((socket, _), (), ()) = tokio::join!(
            async { listener.accept().await.unwrap() }, check.clone(), check
        );
        drop(socket);
    }).await.unwrap();
}

#[tokio::test]
async fn editor_streams_share_revocation_only_until_the_last_matching_stream_ends() {
    let app = state();
    let id = Uuid::new_v4();
    let connect = |state: AppState, id, cookie: &str| Gate { state, id, cookie: digest(cookie) }.subscribe();
    let first = connect(app.clone(), id, "original");
    let other = connect(app.clone(), id, "original");
    assert!(Arc::ptr_eq(&first, &other));
    assert!(!Arc::ptr_eq(&first, &connect(app.clone(), id, "rotated")));
    assert!(!Arc::ptr_eq(&first, &connect(app.clone(), Uuid::new_v4(), "original")));
    assert!(!Arc::ptr_eq(&first, &connect(state(), id, "original")));
    let released = Arc::downgrade(&first);
    drop(first);
    assert!(released.upgrade().is_some());
    app.shutdown.cancel();
    timeout(Duration::from_secs(1), other.revoked.clone()).await.unwrap();
    assert!(!Arc::ptr_eq(&other, &connect(app, id, "original")));
    drop(other);
    assert!(released.upgrade().is_none());
}

#[tokio::test]
async fn proxy_isolates_credentials_rewrites_redirects_and_signals_native_readiness() {
    for native in [false, true] {
        let id = Uuid::new_v4();
        let origin = "https://example.invalid:8443";
        let (stream, mut peer) = duplex(8192);
        let upstream = Upstream {
            id,
            origin: origin.into(),
            path: if native { "/".into() } else { format!("/sessions/{id}/editor/?q=test") },
            host: "localhost".into(),
            headers: forwarding(origin, (!native).then_some("broker-credential")).unwrap(),
            bootstrap: native,
            stream: Box::new(stream),
        };
        let request = axum::http::Request::builder()
            .header(header::COOKIE, "galaris_code=hidden-cookie")
            .header(header::AUTHORIZATION, "Bearer hidden-app")
            .header(header::CONNECTION, "X-Only-Here")
            .header("X-Only-Here", "hidden-hop")
            .header("X-Forwarded-Host", "hidden-host")
            .body(Body::empty()).unwrap();
        let gate = Gate { state: state(), id, cookie: digest("hidden-cookie") };
        let server = tokio::spawn(async move {
            let mut raw = Vec::new();
            while !raw.ends_with(b"\r\n\r\n") {
                raw.push(peer.read_u8().await.unwrap());
                assert!(raw.len() < 4096);
            }
            let request = String::from_utf8(raw).unwrap().to_ascii_lowercase();
            assert!(!request.contains("hidden-"));
            assert!(request.contains("x-forwarded-host: example.invalid:8443"));
            if native {
                assert!(request.starts_with("get / http/1.1"));
                assert!(!request.contains("authorization:"));
                assert!(request.contains("accept-encoding: identity"));
            } else {
                assert!(request.starts_with(&format!("get /sessions/{id}/editor/?q=test http/1.1")));
                assert!(request.contains("authorization: bearer broker-credential"));
            }
            let html = if native {
                format!("<body>{}editor</body>", "x".repeat(2 * 1024 * 1024 + 1))
            } else {
                "<body>editor</body>".to_owned()
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nLocation: /asset\r\nSet-Cookie: attacker=1\r\nX-Frame-Options: DENY\r\n\r\n{html}",
                html.len()
            );
            peer.write_all(response.as_bytes()).await.unwrap();
        });
        timeout(Duration::from_secs(3), async {
            let response = http::proxy(gate, upstream, request).await.unwrap();
            let headers = response.headers();
            assert_eq!(headers[header::X_FRAME_OPTIONS], "SAMEORIGIN");
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
            assert!(!headers.contains_key(header::SET_COOKIE));
            assert_eq!(headers[header::LOCATION].to_str().unwrap(), format!("/api/code/gateway/{id}/editor/asset"));
            let bytes = crate::core::http::read_body(response.into_body()).await.unwrap();
            let html = std::str::from_utf8(&bytes).unwrap();
            assert!(html.contains("editor"));
            if native {
                assert!(html.len() > 2 * 1024 * 1024);
            }
            assert_eq!(html.contains("galaris.code.ready"), native);
            assert_eq!(html.contains(origin), native);
            assert_eq!(html.contains(&id.to_string()), native);
            server.await.unwrap();
        }).await.unwrap();
    }
}
