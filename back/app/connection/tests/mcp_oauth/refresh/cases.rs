#[tokio::test]
async fn stalled_token_body_does_not_invalidate_the_grant() {
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    crate::core::tls::install_default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/token", listener.local_addr().unwrap());
    let grant = serde_json::json!({
        "server_url":url, "token_endpoint":url,
        "client":{"client_id":"synthetic"}, "token":{"refresh_token":"synthetic"}
    });
    let peer = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 4096];
        assert!(socket.read(&mut bytes).await.unwrap() > 0);
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{").await.unwrap();
        socket
    });
    // Keep the accepted socket open until the client returns. An explicit
    // rejection would yield Some(null) and clear the stored token.
    let result = tokio::time::timeout(Duration::from_secs(3),
        crate::core::settings::TEST_CONTROL_TIMEOUT.scope(
            Some(Duration::from_millis(250)), exchange(&grant),
        ),
    ).await.unwrap();
    let _socket = peer.await.unwrap();
    assert!(result.is_none());
}
