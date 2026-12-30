use super::*;
use tokio::{io::{AsyncReadExt, AsyncWriteExt, duplex}, time::timeout};

#[test]
fn editor_resources_stay_below_the_session_prefix() {
    assert_eq!(encode_path("out/série #1.js").unwrap(), "out/s%C3%A9rie%20%231.js");
    assert_eq!(encode_path("out/\x7f.js").unwrap(), "out/%7F.js");
    for invalid in ["../other", "%2e%2e/config", "x%2f..%2fuser", "src%5cfile", "/host", "src%00"] {
        assert!(encode_path(invalid).is_err(), "{invalid}");
    }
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
            let response = http::proxy(std::future::pending(), upstream, request).await.unwrap();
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
