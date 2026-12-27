use std::{
    io::{BufRead, BufReader, Read, Write},
    sync::Arc,
    time::Duration,
};

use reqwest::header::HeaderValue;
use rustls::{
    ServerConfig, ServerConnection, StreamOwned,
    pki_types::{CertificateDer, PrivateKeyDer},
};

use super::*;

#[test]
fn accepts_long_signed_paths_without_accepting_userinfo() {
    let path = "a".repeat(8193);
    let valid = Url::parse(&format!("https://example.invalid/{path}")).unwrap();
    validate_url(&valid).unwrap();
    let invalid = Url::parse(&format!("https://user@example.invalid/{path}")).unwrap();
    assert!(validate_url(&invalid).is_err());
}

#[tokio::test]
async fn request_preserves_authorization_on_its_tls_peer_but_never_follows_redirects() {
    // Reuse the repository's synthetic, loopback-only certificate. The peer
    // is reachable only through this test's manual pin, not production egress.
    let cert = include_bytes!("../../bridge/mail/imap/fixtures/synthetic-cert.der");
    let key = include_bytes!("../../bridge/mail/imap/fixtures/synthetic-key.der");
    let provider = crate::core::tls::provider();
    let server = Arc::new(
        ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(cert.as_slice())],
                PrivateKeyDer::try_from(key.as_slice()).unwrap(),
            )
            .unwrap(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let url = Url::parse(&format!("https://localhost:{}/fixture", address.port())).unwrap();
    let mut redirect = url.clone();
    redirect.set_path("/never-follow");
    let server = tokio::spawn(async move {
        let (socket, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let socket = socket.into_std().unwrap();
        socket.set_nonblocking(false).unwrap();
        tokio::task::spawn_blocking(move || {
        socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        socket.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
        let tls = ServerConnection::new(server).unwrap();
        let mut wire = BufReader::new(StreamOwned::new(tls, socket));
        let mut headers = Vec::new();
        loop {
            let mut line = Vec::new();
            assert_ne!(wire.read_until(b'\n', &mut line).unwrap(), 0);
            if line == b"\r\n" { break; }
            headers.push(line);
        }
        assert!(headers[0] == b"POST /fixture HTTP/1.1\r\n");
        assert!(headers.iter().any(|line| line.eq_ignore_ascii_case(b"authorization: vapid t=synthetic-fixture, k=synthetic-public\r\n")));
        assert!(headers.iter().any(|line| line.eq_ignore_ascii_case(format!("host: localhost:{}\r\n", address.port()).as_bytes())));
        assert!(!headers.iter().any(|line| line.to_ascii_lowercase().starts_with(b"proxy-authorization:")));
        let mut body = [0; 3];
        wire.read_exact(&mut body).unwrap();
        assert!(body == [15, 42, 17]);
        write!(wire.get_mut(), "HTTP/1.1 302 Found\r\nLocation: {redirect}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        wire.get_mut().flush().unwrap();
        }).await.unwrap();
    });
    assert!(matches!(
        pinned_client(&url, None).await,
        Err(Error::Refused)
    ));
    let client = client_builder()
        .add_root_certificate(reqwest::Certificate::from_der(cert).unwrap())
        .resolve_to_addrs("localhost", &[address])
        .build()
        .unwrap();
    let mut auth = HeaderValue::from_static("vapid t=synthetic-fixture, k=synthetic-public");
    auth.set_sensitive(true);
    let mut headers = HeaderMap::new();
    headers.insert(header::AUTHORIZATION, auth);
    headers.insert(
        header::PROXY_AUTHORIZATION,
        HeaderValue::from_static("synthetic proxy credential"),
    );
    headers.insert(
        header::HOST,
        HeaderValue::from_static("not-the-pinned-host.invalid"),
    );
    let status = request(&client, Method::POST, url, headers, Some(vec![15, 42, 17]))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, reqwest::StatusCode::FOUND);
    server.await.unwrap();
}
