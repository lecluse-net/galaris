use super::*;

#[tokio::test]
async fn idle_notices_arrivals_and_closes_the_socket_on_cancellation() {
    let (port, peer) = fixture::serve_idle().await;
    let mut subscription = idle::open(fixture::settings(port, Security::StartTls))
        .await.unwrap().unwrap();
    assert_eq!(timeout(Duration::from_secs(3), subscription.events.recv()).await.unwrap(), Some(()));
    drop(subscription);
    peer.await.unwrap();
}

#[tokio::test]
async fn list_only_after_implicit_or_upgraded_tls() {
    for security in [Security::Tls, Security::StartTls] {
        let (port, fixture) = fixture::serve(security).await;
        let discovered = discover_with_trust(fixture::settings(port, security), fixture::trust())
            .await
            .unwrap();
        fixture.await.unwrap();
        assert_eq!(discovered.len(), 3);
        assert_eq!(discovered[0].name, "INBOX");
        assert_eq!(discovered[0].role, Some("inbox"));
        assert_eq!(discovered[1].name, "Envoy&AOk-s");
        assert_eq!(discovered[1].label, "Envoyés");
        assert_eq!(discovered[1].delimiter, None);
        assert_eq!(discovered[1].role, Some("sent"));
        assert_eq!(discovered[2].name, "Other box/x");
        assert!(!discovered[2].selectable);
    }
}

#[tokio::test]
async fn starttls_denial_never_sends_login_in_cleartext() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let provider = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut wire = BufReader::new(socket);
        wire.get_mut().write_all(b"* OK hello\r\n").await.unwrap();
        let mut line = Vec::new();
        wire.read_until(b'\n', &mut line).await.unwrap();
        assert!(line == b"A0 STARTTLS\r\n");
        wire.get_mut()
            .write_all(b"A0 NO try login instead\r\n")
            .await
            .unwrap();
        let mut buffer = [0; 32];
        assert_eq!(
            timeout(Duration::from_secs(3), wire.read(&mut buffer))
                .await
                .unwrap()
                .unwrap(),
            0
        );
    });
    assert_eq!(
        discover_with_trust(
            fixture::settings(port, Security::StartTls),
            fixture::trust()
        )
        .await,
        Err(Failure::Unavailable)
    );
    provider.await.unwrap();
}

#[test]
fn response_bounds_and_mailbox_filenames_are_not_interchangeable() {
    let mut input = BufReader::new(io::Cursor::new(vec![b'x'; 16 * 1024 + 1]));
    assert_eq!(
        read_line(&mut input),
        Err(Failure::Unavailable)
    );
    let mut large = vec![b'x'; 2 * 1024 * 1024 + 1];
    let size = large.len();
    large.extend_from_slice(b"\r\nnext\r\n");
    let mut input = BufReader::new(io::Cursor::new(large));
    assert_eq!(read_line(&mut input).unwrap().len(), size);
    assert_eq!(read_line(&mut input).unwrap(), b"next");
    assert_eq!(quoted(""), Ok("\"\"".into()));
    assert_eq!(quoted(&"x".repeat(4097)).unwrap().len(), 4099);
    assert_eq!(
        read_literal(&mut io::Cursor::new(b"short"), usize::MAX),
        Err(Failure::Unavailable)
    );
    assert_eq!(quoted("credential\r\nA2 LIST"), Err(Failure::Configuration));
    assert_eq!(display_name("A&-B &broken-"), "A&B &broken-");
    assert!(folder(b"* LIST (\\Sent) \"/\" \"x\" ignored", None).is_none());
    assert!(folder(b"* LIST (\\Sent) \"/\" \"x\ny\"", None).is_none());
}
